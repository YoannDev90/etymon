//! Versioned JSON output for agents.

use std::fmt;

use anyhow::Result;
use serde_json::{Value, json};

/// Version of the machine-readable schema.
pub const SCHEMA: u64 = 1;

/// Builds a successful envelope and merges `fields` into it.
pub fn value(command: &str, fields: Value) -> Value {
    envelope(command, true, fields)
}

/// Builds an envelope with an explicit success flag.
pub fn envelope(command: &str, ok: bool, fields: Value) -> Value {
    let mut object = match fields {
        Value::Object(object) => object,
        _ => serde_json::Map::new(),
    };
    object.insert("schema".to_string(), json!(SCHEMA));
    object.insert("command".to_string(), json!(command));
    object.insert("ok".to_string(), json!(ok));
    Value::Object(object)
}

/// Builds a structured error envelope.
pub fn error(command: &str, code: &str, message: &str) -> Value {
    envelope(
        command,
        false,
        json!({"error": {"code": code, "message": message}}),
    )
}

/// Prints one JSON value on stdout.
pub fn emit(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}

/// Marker for a command that has no JSON form.
#[derive(Debug)]
pub struct Unsupported;

impl fmt::Display for Unsupported {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("--json is not supported for this command")
    }
}

impl std::error::Error for Unsupported {}

/// Returns the error used when a command has no JSON form.
pub fn unsupported() -> anyhow::Error {
    anyhow::Error::new(Unsupported)
}

/// Marker for an error whose report was already emitted as JSON.
#[derive(Debug)]
pub struct Reported;

impl fmt::Display for Reported {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the report was already emitted")
    }
}

impl std::error::Error for Reported {}

/// Returns an error that tells `main` not to print another JSON error.
pub fn reported() -> anyhow::Error {
    anyhow::Error::new(Reported)
}
