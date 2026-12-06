//! Portable derived artifacts: list, verify, publish and fetch.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use etymon_cas::Store as CasStore;
use etymon_core::hash::{decode_object, encode_object, hash_payload};
use etymon_core::object::ObjectType;
use etymon_index::{Manifest, Store};
use serde_json::json;

use crate::json;
use crate::{IndexAction, cas, discover, parse_oid};

pub fn run(action: IndexAction, json_output: bool) -> Result<()> {
    match action {
        IndexAction::List { kind } => list(kind.as_deref(), json_output),
        IndexAction::Verify => verify(json_output),
        IndexAction::Publish {
            server,
            kind,
            tls_ca,
            tls_server_name,
        } => publish(
            &server,
            kind.as_deref(),
            tls_ca,
            tls_server_name,
            json_output,
        ),
        IndexAction::Fetch {
            manifest,
            server,
            tls_ca,
            tls_server_name,
        } => fetch(&manifest, &server, tls_ca, tls_server_name, json_output),
    }
}

fn store() -> Result<Store> {
    let repo = discover()?;
    Ok(Store::open(repo.artifacts_dir()))
}

fn list(kind: Option<&str>, json_output: bool) -> Result<()> {
    let store = store()?;
    let keys = store.list(kind)?;
    let mut entries = Vec::new();
    for key in keys {
        let entry = match store.get(&key) {
            Ok(artifact) => json!({
                "kind": key.kind(),
                "subject": key.subject().to_hex(),
                "schema": key.schema(),
                "oid": artifact.oid.to_hex(),
                "length": artifact.bytes.len(),
            }),
            // Listing is a view, not a check: a corrupt artifact still appears,
            // and `index verify` is what reports it as a failure.
            Err(error) => json!({
                "kind": key.kind(),
                "subject": key.subject().to_hex(),
                "schema": key.schema(),
                "error": error.to_string(),
            }),
        };
        entries.push(entry);
    }
    if json_output {
        json::emit(&json::value(
            "index",
            json!({"artifacts": entries, "count": entries.len()}),
        ))?;
        return Ok(());
    }
    for entry in &entries {
        if let Some(error) = entry["error"].as_str() {
            println!(
                "{:<24} {:<16} v{:<4} {}",
                entry["kind"].as_str().unwrap_or(""),
                entry["subject"].as_str().unwrap_or(""),
                entry["schema"],
                error
            );
            continue;
        }
        println!(
            "{:<24} {:<16} v{:<4} {} {}",
            entry["kind"].as_str().unwrap_or(""),
            entry["subject"].as_str().unwrap_or(""),
            entry["schema"],
            entry["oid"].as_str().unwrap_or(""),
            entry["length"]
        );
    }
    println!("{} artifact(s)", entries.len());
    Ok(())
}

fn verify(json_output: bool) -> Result<()> {
    let store = store()?;
    let problems = store.verify()?;
    if json_output {
        let entries: Vec<_> = problems
            .iter()
            .map(|problem| {
                json!({
                    "kind": problem.key.kind(),
                    "subject": problem.key.subject().to_hex(),
                    "schema": problem.key.schema(),
                    "message": problem.message,
                })
            })
            .collect();
        let value = json::envelope(
            "index",
            problems.is_empty(),
            json!({"problems": entries, "checked": store.list(None)?.len()}),
        );
        json::emit(&value)?;
        if !problems.is_empty() {
            return Err(json::reported());
        }
        return Ok(());
    }
    for problem in &problems {
        eprintln!("{}: {}", problem.key, problem.message);
    }
    if problems.is_empty() {
        println!("{} artifact(s) verified", store.list(None)?.len());
        Ok(())
    } else {
        bail!("{} artifact(s) failed verification", problems.len())
    }
}

fn publish(
    server: &str,
    kind: Option<&str>,
    tls_ca: Option<PathBuf>,
    tls_server_name: Option<String>,
    json_output: bool,
) -> Result<()> {
    let store = store()?;
    let manifest = Manifest::from_store(&store, kind)?;
    if manifest.entries.is_empty() {
        bail!("no artifacts to publish; run a semantic command first");
    }
    let client = cas::client(cas::parse_server(server)?, tls_ca, tls_server_name)?;

    for entry in &manifest.entries {
        let artifact = store.get(&entry.key)?;
        let encoded = encode_object(ObjectType::Blob, &artifact.bytes);
        client
            .put_resumable(entry.oid, &encoded, 8 << 20)
            .with_context(|| format!("publishing {}", entry.key))?;
    }

    let bytes = manifest.encode()?;
    let oid = hash_payload(ObjectType::Blob, &bytes);
    let encoded = encode_object(ObjectType::Blob, &bytes);
    client
        .put_resumable(oid, &encoded, 8 << 20)
        .context("publishing the manifest")?;

    if json_output {
        json::emit(&json::value(
            "index",
            json!({
                "manifest": oid.to_hex(),
                "artifacts": manifest.entries.len(),
            }),
        ))?;
    } else {
        println!("{oid}");
    }
    Ok(())
}

fn fetch(
    manifest: &str,
    server: &str,
    tls_ca: Option<PathBuf>,
    tls_server_name: Option<String>,
    json_output: bool,
) -> Result<()> {
    let manifest_oid = parse_oid(manifest)?;
    let client = cas::client(cas::parse_server(server)?, tls_ca, tls_server_name)?;
    let encoded = client.download(manifest_oid)?;
    CasStore::verify(manifest_oid, &encoded)?;
    let (object_kind, payload) = decode_object(&encoded)?;
    if object_kind != ObjectType::Blob {
        bail!("the manifest object is not a blob");
    }
    let manifest = Manifest::decode(payload)?;
    if manifest.oid()? != manifest_oid {
        bail!("the manifest does not hash to {manifest_oid}");
    }

    let store = store()?;
    for entry in &manifest.entries {
        let encoded = client
            .download(entry.oid)
            .with_context(|| format!("fetching {}", entry.key))?;
        CasStore::verify(entry.oid, &encoded)?;
        let (object_kind, payload) = decode_object(&encoded)?;
        if object_kind != ObjectType::Blob {
            bail!("{} is not a blob", entry.key);
        }
        if payload.len() as u64 != entry.length {
            bail!(
                "{} declares {} bytes, received {}",
                entry.key,
                entry.length,
                payload.len()
            );
        }
        store.put_verified(entry.key.clone(), entry.oid, payload)?;
    }

    if json_output {
        json::emit(&json::value(
            "index",
            json!({
                "manifest": manifest_oid.to_hex(),
                "artifacts": manifest.entries.len(),
            }),
        ))?;
    } else {
        println!("{} artifact(s) fetched", manifest.entries.len());
    }
    Ok(())
}
