//! Portable derived artifacts: list, verify, publish and fetch.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ed25519_dalek::{SigningKey, VerifyingKey};
use etymon_cas::Store as CasStore;
use etymon_core::hash::{decode_object, encode_object, hash_payload};
use etymon_core::object::ObjectType;
use etymon_index::{Manifest, SignedManifest, Store, is_signed_envelope};
use serde_json::json;

use crate::json;
use crate::{IndexAction, cas, discover, parse_oid};

pub fn run(action: IndexAction, json_output: bool) -> Result<()> {
    match action {
        IndexAction::List { kind } => list(kind.as_deref(), json_output),
        IndexAction::Verify => verify(json_output),
        IndexAction::Keygen { out } => keygen(&out, json_output),
        IndexAction::Publish {
            server,
            kind,
            tls_ca,
            tls_server_name,
            sign_key,
        } => publish(
            &server,
            kind.as_deref(),
            tls_ca,
            tls_server_name,
            sign_key.as_deref(),
            json_output,
        ),
        IndexAction::Fetch {
            manifest,
            server,
            tls_ca,
            tls_server_name,
            verify_key,
        } => fetch(
            &manifest,
            &server,
            tls_ca,
            tls_server_name,
            verify_key.as_deref(),
            json_output,
        ),
    }
}

fn store() -> Result<Store> {
    let repo = discover()?;
    Ok(Store::open(repo.artifacts_dir()))
}

fn keygen(out: &Path, json_output: bool) -> Result<()> {
    let mut secret = [0u8; 32];
    fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut secret))
        .context("reading 32 bytes from /dev/urandom")?;
    let key = SigningKey::from_bytes(&secret);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(out)
        .with_context(|| format!("create {}", out.display()))?;
    writeln!(file, "{}", hex_encode(&secret))?;
    let public = hex_encode(&key.verifying_key().to_bytes());
    if json_output {
        json::emit(&json::value(
            "index",
            json!({"public_key": public, "secret_key": out}),
        ))?;
    } else {
        println!("{public}");
    }
    Ok(())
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
    sign_key: Option<&Path>,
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

    let signed = match sign_key {
        Some(path) => {
            let key = read_signing_key(path)?;
            let signed = SignedManifest::sign(&manifest, &key)?;
            let bytes = signed.encode()?;
            let signed_oid = hash_payload(ObjectType::Blob, &bytes);
            let encoded = encode_object(ObjectType::Blob, &bytes);
            client
                .put_resumable(signed_oid, &encoded, 8 << 20)
                .context("publishing the signed manifest")?;
            Some((signed_oid, signed))
        }
        None => None,
    };

    if json_output {
        let mut value = json!({
            "manifest": oid.to_hex(),
            "artifacts": manifest.entries.len(),
        });
        if let Some((signed_oid, signed)) = &signed {
            value["signed_manifest"] = json!(signed_oid.to_hex());
            value["signer"] = json!(hex_encode(&signed.signer));
        }
        json::emit(&json::value("index", value))?;
    } else if let Some((signed_oid, signed)) = &signed {
        println!("manifest {}", oid.to_hex());
        println!("signed {}", signed_oid.to_hex());
        println!("signer {}", hex_encode(&signed.signer));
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
    verify_key: Option<&str>,
    json_output: bool,
) -> Result<()> {
    let input_oid = parse_oid(manifest)?;
    let client = cas::client(cas::parse_server(server)?, tls_ca, tls_server_name)?;
    let first = download_blob(&client, input_oid)?;
    let (manifest_oid, manifest_bytes, signer, verified) = match SignedManifest::decode(&first) {
        Ok(signed) => {
            let expected = match verify_key {
                Some(value) => Some(read_verifying_key(value)?),
                None => None,
            };
            let verified = expected.is_some();
            let manifest_oid = signed.manifest;
            let manifest_bytes = download_blob(&client, manifest_oid)?;
            signed.verify(&manifest_bytes, expected.as_ref())?;
            (manifest_oid, manifest_bytes, Some(signed.signer), verified)
        }
        Err(error) => {
            if is_signed_envelope(&first) {
                bail!("the signed manifest envelope is invalid: {error}");
            }
            if verify_key.is_some() {
                bail!("the manifest is not signed");
            }
            (input_oid, first, None, false)
        }
    };
    let manifest = Manifest::decode(&manifest_bytes)?;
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
        let mut value = json!({
            "manifest": manifest_oid.to_hex(),
            "artifacts": manifest.entries.len(),
            "signed": signer.is_some(),
            "verified": verified,
        });
        if let Some(signer) = signer {
            value["signer"] = json!(hex_encode(&signer));
        }
        json::emit(&json::value("index", value))?;
    } else {
        if let Some(signer) = signer {
            if verified {
                println!("signed by {} (verified)", hex_encode(&signer));
            } else {
                println!(
                    "self-signed by {} (not verified; pass --verify-key)",
                    hex_encode(&signer)
                );
            }
        }
        println!("{} artifact(s) fetched", manifest.entries.len());
    }
    Ok(())
}

fn download_blob(client: &etymon_cas::Client, oid: etymon_core::oid::Oid) -> Result<Vec<u8>> {
    let encoded = client.download(oid)?;
    CasStore::verify(oid, &encoded)?;
    let (object_kind, payload) = decode_object(&encoded)?;
    if object_kind != ObjectType::Blob {
        bail!("object {oid} is not a blob");
    }
    Ok(payload.to_vec())
}

fn read_signing_key(path: &Path) -> Result<SigningKey> {
    let text =
        fs::read_to_string(path).with_context(|| format!("read signing key {}", path.display()))?;
    let bytes =
        decode_hex(text.trim()).ok_or_else(|| anyhow::anyhow!("signing key is not hexadecimal"))?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("signing key must be 32 bytes"))?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn read_verifying_key(value: &str) -> Result<VerifyingKey> {
    let text = if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        value.to_string()
    } else {
        fs::read_to_string(value).with_context(|| format!("read public key {value}"))?
    };
    let bytes =
        decode_hex(text.trim()).ok_or_else(|| anyhow::anyhow!("public key is not hexadecimal"))?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("public key must be 32 bytes"))?;
    VerifyingKey::from_bytes(&bytes).map_err(|error| anyhow::anyhow!("public key: {error}"))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks(2) {
        let high = char::from(pair[0]).to_digit(16)?;
        let low = char::from(pair[1]).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
    }
    Some(out)
}
