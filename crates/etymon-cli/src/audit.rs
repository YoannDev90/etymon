//! Generating audit keys, signing checkpoints and verifying the trail.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use etymon_log::{Log, Operation};
use serde_json::json;

use crate::{AuditAction, discover, json};

/// Runs one `etymon audit` action.
pub fn run(action: AuditAction, json_output: bool) -> Result<()> {
    match action {
        AuditAction::Keygen { out } => keygen(out.as_deref(), json_output),
        AuditAction::Checkpoint { key } => checkpoint(key.as_deref(), json_output),
        AuditAction::Verify { key } => verify(&key, json_output),
        AuditAction::Journal {
            symbol,
            actor,
            rev,
            limit,
        } => crate::journal::run(symbol.as_deref(), actor.as_deref(), &rev, limit),
    }
}

/// Writes a secret key and its public key, and prints the public key.
fn keygen(out: Option<&Path>, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let path = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| repo.root().join(etymon_audit::DEFAULT_KEY));
    let public =
        etymon_audit::write_keypair(&path).with_context(|| format!("write {}", path.display()))?;
    let public_path = etymon_audit::public_path(&path);
    if json_output {
        json::emit(&json::value(
            "audit",
            json!({
                "secret_key": path.display().to_string(),
                "public_key": etymon_audit::hex(&public),
                "public_key_file": public_path.display().to_string(),
            }),
        ))?;
    } else {
        println!("{}", etymon_audit::hex(&public));
        println!("secret key: {}", path.display());
        println!("public key: {}", public_path.display());
    }
    Ok(())
}

/// Appends one checkpoint for the current state.
fn checkpoint(key: Option<&Path>, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let path = match key {
        Some(path) => path.to_path_buf(),
        None => match std::env::var(etymon_audit::KEY_ENV) {
            Ok(value) => PathBuf::from(value),
            Err(_) => repo.root().join(etymon_audit::DEFAULT_KEY),
        },
    };
    let key = etymon_audit::Keypair::from_secret_file(&path)
        .with_context(|| format!("read audit key {}", path.display()))?;
    let mut log =
        Log::open_writer(repo.log_dir()).context("open the log writer; stop the daemon first")?;
    let entry = etymon_audit::checkpoint(&mut log, &key)?;
    let (sequence, signature) = match entry.operations.first() {
        Some(Operation::AuditCheckpoint {
            sequence,
            signature,
            ..
        }) => (*sequence, signature.0),
        _ => bail!("the appended entry is not a checkpoint"),
    };
    if json_output {
        json::emit(&json::value(
            "audit",
            json!({
                "checkpoint": sequence,
                "entry": entry.sequence,
                "signature": etymon_audit::hex(&signature),
                "public_key": etymon_audit::hex(&key.public_key()),
            }),
        ))?;
    } else {
        println!(
            "checkpoint at sequence {sequence} (entry {}), signed by {}",
            entry.sequence,
            etymon_audit::hex(&key.public_key())
        );
    }
    Ok(())
}

/// Verifies every checkpoint in the retained log.
fn verify(keys: &[PathBuf], json_output: bool) -> Result<()> {
    let repo = discover()?;
    let paths = if keys.is_empty() {
        let default = repo.root().join(etymon_audit::DEFAULT_PUBLIC);
        if default.exists() {
            vec![default]
        } else {
            bail!(
                "pass --key <public key file>; the default {} does not exist",
                default.display()
            );
        }
    } else {
        keys.to_vec()
    };
    let mut trusted = Vec::with_capacity(paths.len());
    for path in &paths {
        trusted.push(
            etymon_audit::read_public_key(path)
                .with_context(|| format!("read audit key {}", path.display()))?,
        );
    }
    let log = Log::open(repo.log_dir())?;
    let mut report = etymon_audit::verify(&log, &trusted)?;
    if report.checkpoints == 0 && report.errors.is_empty() {
        report
            .errors
            .push("no checkpoints in the retained log".to_string());
    }

    if json_output {
        let mut value = json!({
            "checkpoints": report.checkpoints,
            "entries": report.entries,
            "errors": report.errors,
        });
        if let Some(sequence) = report.last_sequence {
            value["last_sequence"] = json!(sequence);
        }
        if let Some(signature) = report.last_signature {
            value["last_signature"] = json!(etymon_audit::hex(&signature));
        }
        if report.ok() {
            json::emit(&json::value("audit", value))?;
            Ok(())
        } else {
            json::emit(&json::envelope("audit", false, value))?;
            Err(json::reported())
        }
    } else if report.ok() {
        println!(
            "{} checkpoint(s) verified; the log is at sequence {}",
            report.checkpoints, report.entries
        );
        match (report.last_sequence, report.last_signature) {
            (Some(sequence), Some(signature)) => println!(
                "last checkpoint: sequence {sequence}, signature {}",
                etymon_audit::hex(&signature)
            ),
            _ => println!("no checkpoints in the retained log"),
        }
        Ok(())
    } else {
        for error in &report.errors {
            eprintln!("etymon: {error}");
        }
        bail!("the audit trail did not verify")
    }
}

/// Appends a checkpoint when the environment asks for one after a local write.
pub fn maybe_checkpoint(log: &mut Log) -> Result<()> {
    etymon_audit::maybe_checkpoint_from_env(log)?;
    Ok(())
}
