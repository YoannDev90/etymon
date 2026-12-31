//! The read-only MCP server, driven over stdio.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

/// A server process, rooted at one repository.
struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Server {
    fn start(repository: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_etymon"))
            .args(["mcp", "serve", "--repository"])
            .arg(repository)
            .env("ETYMON_NO_DAEMON", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the server");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
        }
    }

    /// Sends one line and reads one line back.
    fn call(&mut self, request: Value) -> Value {
        writeln!(self.stdin, "{request}").expect("write a request");
        self.stdin.flush().expect("flush");
        self.read()
    }

    /// Sends one `Content-Length` frame and reads one line back.
    fn frame(&mut self, request: Value) -> Value {
        let body = serde_json::to_string_pretty(&request).expect("serialize");
        assert!(body.contains('\n'), "the framed body should carry newlines");
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("write a frame");
        self.stdin.flush().expect("flush");
        self.read()
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read a response");
        assert!(!line.is_empty(), "the server closed stdout");
        serde_json::from_str(&line).expect("a JSON response")
    }

    /// Sends a notification, which gets no answer, then a ping to wait for it.
    fn notify(&mut self, request: Value) {
        writeln!(self.stdin, "{request}").expect("write a notification");
        self.stdin.flush().expect("flush");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tool(name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
}

fn repository() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    assert!(run(&root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input) * 2\n}\n",
    )
    .expect("write");
    assert!(run(&root, &["commit", "-m", "one"]).status.success());
    (dir, root)
}

fn run(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_etymon"))
        .args(args)
        .current_dir(root)
        .env("ETYMON_NO_DAEMON", "1")
        .env("ETYMON_NAME", "Test")
        .env("ETYMON_EMAIL", "test@example.com")
        .output()
        .expect("run etymon")
}

#[test]
fn initialize_lists_the_tools_and_answers_a_call() {
    let (_dir, root) = repository();
    let mut server = Server::start(&root);

    let initialized = server.call(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2024-11-05"},
    }));
    assert_eq!(initialized["result"]["serverInfo"]["name"], "etymon");
    assert!(
        initialized["result"]["protocolVersion"]
            .as_str()
            .is_some_and(|version| !version.is_empty())
    );

    // A notification expects no answer; the ping that follows proves it was read.
    server.notify(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let ping = server.call(json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}));
    assert_eq!(ping["result"], json!({}));

    let listed = server.call(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}));
    let tools = listed["result"]["tools"].as_array().expect("tools");
    let names = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
        .collect::<Vec<_>>();
    assert!(names.contains(&"etymon_callers"), "{names:?}");
    assert!(names.contains(&"etymon_context"), "{names:?}");
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }

    let called = server.call(tool("etymon_callers", json!({"name": "tokenize"})));
    assert_eq!(called["result"]["isError"], false, "{called}");
    let text = called["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let answer: Value = serde_json::from_str(text).expect("the answer is JSON");
    assert_eq!(answer["schema"], 1);
    assert_eq!(answer["command"], "callers");
    assert_eq!(answer["callers"][0]["symbol"], "parse");
}

#[test]
fn origin_and_dead_code_are_tools() {
    let (_dir, root) = repository();
    let mut server = Server::start(&root);

    let listed = server.call(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    let names = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name").to_string())
        .collect::<Vec<_>>();
    assert!(names.contains(&"etymon_origin".to_string()), "{names:?}");
    assert!(names.contains(&"etymon_dead_code".to_string()), "{names:?}");

    let called = server.call(tool("etymon_origin", json!({"symbol": "tokenize"})));
    assert_eq!(called["result"]["isError"], false, "{called}");
    let text = called["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let answer: Value = serde_json::from_str(text).expect("the answer is JSON");
    assert_eq!(answer["command"], "origin");
    assert_eq!(answer["symbol"], "tokenize");

    let called = server.call(tool("etymon_dead_code", json!({})));
    assert_eq!(called["result"]["isError"], false, "{called}");
    let text = called["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let answer: Value = serde_json::from_str(text).expect("the answer is JSON");
    assert_eq!(answer["command"], "dead-code");
    assert!(answer["candidates"].is_array(), "{answer}");
}

#[test]
fn a_write_verb_and_an_escaping_path_are_refused() {
    let (_dir, root) = repository();
    let mut server = Server::start(&root);

    let write = server.call(tool("etymon_commit", json!({"message": "sneaky"})));
    assert_eq!(write["error"]["code"], -32001, "{write}");
    assert!(
        write["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("read-only"))
    );

    let escape = server.call(tool("etymon_symbols", json!({"path": "../etc/passwd"})));
    assert_eq!(escape["error"]["code"], -32001, "{escape}");

    let unknown = server.call(tool("etymon_nonsense", json!({})));
    assert_eq!(unknown["error"]["code"], -32002, "{unknown}");

    let missing = server.call(tool("etymon_callers", json!({})));
    assert_eq!(missing["error"]["code"], -32602, "{missing}");

    let method = server.call(json!({"jsonrpc": "2.0", "id": 9, "method": "resources/list"}));
    assert_eq!(method["error"]["code"], -32601, "{method}");
}

#[test]
fn a_framed_body_with_newlines_round_trips() {
    let (_dir, root) = repository();
    let mut server = Server::start(&root);
    let answer = server.frame(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2024-11-05"},
    }));
    assert_eq!(answer["result"]["serverInfo"]["name"], "etymon");
}

#[test]
fn a_broken_repository_keeps_serving_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut server = Server::start(dir.path());

    let initialized = server.call(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}));
    assert_eq!(initialized["result"]["serverInfo"]["name"], "etymon");

    let called = server.call(tool("etymon_callers", json!({"name": "parse"})));
    assert_eq!(called["result"]["isError"], true, "{called}");

    // Still serving after the failure.
    let again = server.call(json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}));
    assert_eq!(again["result"], json!({}));
}
