//! A read-only MCP server over the existing queries.
//!
//! Every tool is a thin wrapper: the server runs the same binary with `--json`
//! in the configured repository and returns the envelope the CLI already
//! produces, so there is one implementation of every query and one schema. The
//! server never writes the log, the worktree, a workspace or an object, never
//! runs a shell and never runs user code; a write verb is refused by name.
//!
//! The transport is JSON-RPC 2.0 over stdin and stdout, one message per line, or
//! an LSP-style `Content-Length` frame when a body carries newlines.

use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

use crate::McpAction;

/// The MCP protocol version this server speaks.
const PROTOCOL: &str = "2024-11-05";
/// A tool that would write, refused by name.
const FORBIDDEN: i64 = -32001;
/// A tool the server does not serve.
const UNKNOWN_TOOL: i64 = -32002;
/// A request that is not JSON-RPC.
const INVALID_REQUEST: i64 = -32600;
/// A method the server does not implement.
const NO_METHOD: i64 = -32601;
/// Arguments that do not match the tool.
const INVALID_PARAMS: i64 = -32602;
/// A frame that is not JSON.
const PARSE_ERROR: i64 = -32700;

/// Verbs that write, refused whatever the tool table says.
const WRITES: &[&str] = &[
    "etymon_commit",
    "etymon_gc",
    "etymon_task",
    "etymon_checkout",
    "etymon_merge",
    "etymon_push",
    "etymon_sync",
    "etymon_repack",
    "etymon_restore",
    "etymon_reset",
];

struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Dispatches the MCP subcommands.
pub fn run(action: McpAction) -> Result<()> {
    match action {
        McpAction::Serve { repository } => serve(repository.as_deref()),
    }
}

/// Serves MCP on stdin and stdout until the client closes stdin.
pub fn serve(repository: Option<&Path>) -> Result<()> {
    let root = match repository {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let root = root
        .canonicalize()
        .with_context(|| format!("resolve {}", root.display()))?;

    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    while let Some(frame) = read_frame(&mut input)? {
        if let Some(response) = handle(&root, &frame) {
            writeln!(output, "{}", serde_json::to_string(&response)?)?;
            output.flush()?;
        }
    }
    Ok(())
}

/// Reads one frame: a line of JSON, or a `Content-Length` body.
fn read_frame(input: &mut impl BufRead) -> Result<Option<String>> {
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(length) = trimmed.strip_prefix("Content-Length:") else {
            return Ok(Some(trimmed.to_string()));
        };
        let length: usize = match length.trim().parse() {
            Ok(length) => length,
            Err(_) => return Ok(Some(trimmed.to_string())),
        };
        let mut header = String::new();
        loop {
            header.clear();
            if input.read_line(&mut header)? == 0 {
                return Err(anyhow!("the client closed the frame header"));
            }
            if header.trim().is_empty() {
                break;
            }
        }
        let mut body = vec![0_u8; length];
        input.read_exact(&mut body)?;
        return Ok(Some(
            String::from_utf8(body).context("the frame is not UTF-8")?,
        ));
    }
}

/// Answers one request; a notification gets no answer.
fn handle(root: &Path, frame: &str) -> Option<Value> {
    let request: Value = match serde_json::from_str(frame) {
        Ok(request) => request,
        Err(error) => {
            return Some(error_response(
                Value::Null,
                RpcError::new(PARSE_ERROR, format!("the frame is not JSON: {error}")),
            ));
        }
    };
    let id = request.get("id").cloned();
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = request.get("params").cloned().unwrap_or(Value::Null);

    // A notification has no id and expects no answer.
    let id = id?;

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "etymon", "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => call_tool(root, &params),
        "" => Err(RpcError::new(INVALID_REQUEST, "a request needs a method")),
        other => Err(RpcError::new(
            NO_METHOD,
            format!("the server does not implement {other}"),
        )),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => error_response(id, error),
    })
}

fn error_response(id: Value, error: RpcError) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": error.code, "message": error.message},
    })
}

/// Runs one tool and returns its JSON as text content.
fn call_tool(root: &Path, params: &Value) -> Result<Value, RpcError> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::new(INVALID_PARAMS, "tools/call needs a tool name"))?;
    if WRITES.contains(&name) {
        return Err(RpcError::new(
            FORBIDDEN,
            format!("{name} writes and this server is read-only"),
        ));
    }
    let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
    let argv = arguments_of(name, &arguments)?;
    match query(root, &argv) {
        Ok(text) => Ok(json!({
            "content": [{"type": "text", "text": text}],
            "isError": false,
        })),
        Err(error) => Ok(json!({
            "content": [{"type": "text", "text": error}],
            "isError": true,
        })),
    }
}

/// Turns a tool call into the arguments of this binary.
fn arguments_of(name: &str, arguments: &Value) -> Result<Vec<String>, RpcError> {
    let mut argv = vec!["--json".to_string()];
    match name {
        "etymon_symbols" => {
            argv.push("symbols".to_string());
            argv.push(required(arguments, "path")?);
        }
        "etymon_map" => {
            argv.push("map".to_string());
            if let Some(rev) = text(arguments, "rev") {
                argv.push(rev);
            }
            if let Some(around) = text(arguments, "around") {
                argv.push("--around".to_string());
                argv.push(around);
                if let Some(depth) = number(arguments, "depth") {
                    argv.push("--depth".to_string());
                    argv.push(depth.to_string());
                }
                if let Some(direction) = text(arguments, "direction") {
                    argv.push("--direction".to_string());
                    argv.push(direction);
                }
            }
        }
        "etymon_context" => {
            argv.push("context".to_string());
            argv.push(required(arguments, "symbol")?);
            if let Some(rev) = text(arguments, "rev") {
                argv.push("--rev".to_string());
                argv.push(rev);
            }
            if let Some(path) = checked(arguments, "path")? {
                argv.push("--path".to_string());
                argv.push(path);
            }
            if flag(arguments, "body") {
                argv.push("--body".to_string());
            }
            for key in ["callers", "calls", "tests"] {
                if let Some(value) = number(arguments, key) {
                    argv.push(format!("--{key}"));
                    argv.push(value.to_string());
                }
            }
        }
        "etymon_callers" => {
            argv.push("callers".to_string());
            argv.push(required(arguments, "name")?);
            if let Some(rev) = text(arguments, "rev") {
                argv.push(rev);
            }
        }
        "etymon_impact" => {
            argv.push("impact".to_string());
            argv.push(required(arguments, "name")?);
            if let Some(rev) = text(arguments, "rev") {
                argv.push(rev);
            }
        }
        "etymon_affected_tests" => {
            argv.push("affected-tests".to_string());
            argv.push(required(arguments, "old")?);
            argv.push(required(arguments, "new")?);
            if flag(arguments, "breaking") {
                argv.push("--breaking".to_string());
            }
        }
        "etymon_history" => {
            argv.push("history".to_string());
            argv.push(required(arguments, "symbol")?);
            if let Some(rev) = text(arguments, "rev") {
                argv.push("--rev".to_string());
                argv.push(rev);
            }
            if let Some(path) = checked(arguments, "path")? {
                argv.push("--path".to_string());
                argv.push(path);
            }
            if let Some(limit) = number(arguments, "limit") {
                argv.push("--limit".to_string());
                argv.push(limit.to_string());
            }
        }
        "etymon_semantic_diff" => {
            argv.push("semantic-diff".to_string());
            argv.push(required(arguments, "old")?);
            argv.push(required(arguments, "new")?);
            if flag(arguments, "noise") {
                argv.push("--noise".to_string());
            }
        }
        "etymon_origin" => {
            argv.push("origin".to_string());
            argv.push(required(arguments, "symbol")?);
            if let Some(rev) = text(arguments, "rev") {
                argv.push(rev);
            }
            if let Some(threshold) = arguments.get("threshold").and_then(Value::as_f64) {
                argv.push("--threshold".to_string());
                argv.push(threshold.to_string());
            }
            if let Some(limit) = number(arguments, "limit") {
                argv.push("--limit".to_string());
                argv.push(limit.to_string());
            }
        }
        "etymon_dead_code" => {
            argv.push("dead-code".to_string());
            if let Some(rev) = text(arguments, "rev") {
                argv.push(rev);
            }
            if let Some(path) = checked(arguments, "path")? {
                argv.push("--path".to_string());
                argv.push(path);
            }
        }
        "etymon_doctor" => {
            argv.push("doctor".to_string());
            if flag(arguments, "deep") {
                argv.push("--deep".to_string());
            }
        }
        other => {
            return Err(RpcError::new(
                UNKNOWN_TOOL,
                format!("no tool named {other}"),
            ));
        }
    }
    Ok(argv)
}

/// Runs the query in the repository and returns its JSON, or why it failed.
fn query(root: &Path, argv: &[String]) -> Result<String, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let output = Command::new(executable)
        .args(argv)
        .current_dir(root)
        // The server is read-only, so a query must not start the daemon that
        // owns the index.
        .env("ETYMON_NO_DAEMON", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("the query exited with {}", output.status)
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn text(arguments: &Value, key: &str) -> Option<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn number(arguments: &Value, key: &str) -> Option<u64> {
    arguments.get(key).and_then(Value::as_u64)
}

fn flag(arguments: &Value, key: &str) -> bool {
    arguments.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A required string argument.
fn required(arguments: &Value, key: &str) -> Result<String, RpcError> {
    checked(arguments, key)?
        .ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("{key} is required")))
}

/// An optional string argument, refused when it would leave the repository.
fn checked(arguments: &Value, key: &str) -> Result<Option<String>, RpcError> {
    let Some(value) = text(arguments, key) else {
        return Ok(None);
    };
    if value.is_empty() {
        return Err(RpcError::new(INVALID_PARAMS, format!("{key} is empty")));
    }
    if value.starts_with('/') || value.split('/').any(|part| part == "..") {
        return Err(RpcError::new(
            FORBIDDEN,
            format!("{key} leaves the repository: {value}"),
        ));
    }
    Ok(Some(value))
}

/// The tool table, each entry a wrapper over one CLI query.
fn tools() -> Vec<Value> {
    let string = |description: &str| json!({"type": "string", "description": description});
    let integer = |description: &str| json!({"type": "integer", "description": description});
    let number = |description: &str| json!({"type": "number", "description": description});
    let boolean = |description: &str| json!({"type": "boolean", "description": description});
    vec![
        json!({
            "name": "etymon_symbols",
            "description": "List the symbols of one file at HEAD.",
            "inputSchema": {
                "type": "object",
                "properties": {"path": string("File, relative to the repository")},
                "required": ["path"],
            },
        }),
        json!({
            "name": "etymon_map",
            "description": "Export the modules, files, symbols and calls of a revision.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rev": string("Revision, HEAD by default"),
                    "around": string("Keep only the call neighbourhood of this symbol"),
                    "depth": integer("Call hops around the symbol"),
                    "direction": string("callers, callees or both"),
                },
            },
        }),
        json!({
            "name": "etymon_context",
            "description": "One canonical slice around a symbol: declaration, callers, calls, tests.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": string("Symbol name, bare or qualified"),
                    "rev": string("Revision, HEAD by default"),
                    "path": string("Disambiguate a name declared in more than one file"),
                    "body": boolean("Include the definition body"),
                    "callers": integer("Maximum callers to list"),
                    "calls": integer("Maximum calls to list"),
                    "tests": integer("Maximum tests to list"),
                },
                "required": ["symbol"],
            },
        }),
        json!({
            "name": "etymon_callers",
            "description": "List the direct callers of a name at a revision.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": string("Name to look for, bare or qualified"),
                    "rev": string("Revision, HEAD by default"),
                },
                "required": ["name"],
            },
        }),
        json!({
            "name": "etymon_impact",
            "description": "List every symbol a change to a name could reach, nearest first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": string("Name to look for, bare or qualified"),
                    "rev": string("Revision, HEAD by default"),
                },
                "required": ["name"],
            },
        }),
        json!({
            "name": "etymon_affected_tests",
            "description": "List the test files a change between two revisions reaches.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "old": string("Older revision"),
                    "new": string("Newer revision"),
                    "breaking": boolean("Follow only signature changes and removals"),
                },
                "required": ["old", "new"],
            },
        }),
        json!({
            "name": "etymon_history",
            "description": "List the commits that changed a symbol.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": string("Symbol name, bare or qualified"),
                    "rev": string("Revision to start from, HEAD by default"),
                    "path": string("Disambiguate a name declared in more than one file"),
                    "limit": integer("Maximum number of commits to walk"),
                },
                "required": ["symbol"],
            },
        }),
        json!({
            "name": "etymon_semantic_diff",
            "description": "Report what changed between two revisions, symbol by symbol.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "old": string("Older revision"),
                    "new": string("Newer revision"),
                    "noise": boolean("Also report layout, comment and order-only changes"),
                },
                "required": ["old", "new"],
            },
        }),
        json!({
            "name": "etymon_origin",
            "description": "Find the symbols whose bodies resemble the one named, closest first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": string("Symbol name, bare or qualified"),
                    "rev": string("Revision to read, HEAD by default"),
                    "threshold": number("Minimum similarity between 0 and 1, 0.6 by default"),
                    "limit": integer("Maximum number of matches to report"),
                },
                "required": ["symbol"],
            },
        }),
        json!({
            "name": "etymon_dead_code",
            "description": "List the functions and methods no resolved call edge reaches.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rev": string("Revision to read, HEAD by default"),
                    "path": string("Keep only paths under this prefix"),
                },
            },
        }),
        json!({
            "name": "etymon_doctor",
            "description": "Answer whether the repository is healthy, one check per line.",
            "inputSchema": {
                "type": "object",
                "properties": {"deep": boolean("Add the fsck object walk")},
            },
        }),
    ]
}
