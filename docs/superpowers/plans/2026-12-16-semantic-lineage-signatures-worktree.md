# Semantic lineage, signatures and the worktree view — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the semantic layer signature-aware, able to follow a symbol through history, and able to compare the working tree with a base revision.

**Architecture:** Add a normalized `signature` to every `Symbol` and carry it through `Change`; add a `lineage` module that walks commits using the tree and extract caches; refactor the semantic diff to tree oids so the working tree can be compared without a commit.

**Tech Stack:** Rust 2024, tree-sitter, `etymon-semantic`, `etymon-cli`, `etymon-repo`, `etymon-workspace`, `serde_json`.

**Spec:** `docs/superpowers/specs/2026-12-16-semantic-lineage-design.md`

## Global Constraints

- No new dependencies. MSRV 1.89. `unsafe` stays denied.
- The extract encoding is canonical and versioned. Bump `symbols` from 3 to 4 and every extractor version; an old extract is a cache miss.
- JSON changes are additive: keep `schema`, `command`, `ok` and every existing field name.
- Every task ends with `cargo test --workspace`, `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` green, then one commit that references its issue.
- Run the tests with `env -u ETYMON_NO_DAEMON`; the sandbox shell has exported it before and four daemon tests fail silently.

## Review Focus

- A string literal with a tab or newline inside a default argument: the extract line format must not break. The signature is hex-encoded in the extract.
- A rename: the signature must not change. The name is replaced by `$` before comparison.
- A body-only edit: `--breaking` must report no caller. The test asserts an empty result.
- A merge that introduced the symbol on a side branch: `history` must follow the parent that has it, not report the merge as the origin.
- An uncommitted working tree: `--worktree` must not append a log entry or move a ref. The test checks the log length and `HEAD` before and after.

---

### Task 1: Add `signature` to `Symbol` and the extract codec

**Files:**
- Modify: `crates/etymon-semantic/src/symbol.rs`
- Modify: `crates/etymon-semantic/src/tree.rs`
- Modify: `crates/etymon-semantic/src/rust.rs`
- Modify: `crates/etymon-semantic/tests/symbols.rs`, `tests/conflicts.rs`, `tests/diff.rs`
- Modify: `crates/etymon-review/tests/screen.rs`, `crates/etymon-codegraph/src/lib.rs`

**Interfaces:**
- Produces: `pub struct Symbol { pub kind, pub name, pub start_line, pub end_line, pub fingerprint, pub sketch, pub signature: String }`
- Produces: `Extract::encode` writes `symbols: 4`; `Extract::decode` accepts only `4`.
- Consumes: nothing.

- [ ] **Step 1: Add the field and a constructor**

In `symbol.rs`, add `pub signature: String` with a doc comment: the declaration prefix before the body, name replaced by `$`. Add:

```rust
impl Symbol {
    /// Builds a symbol. The signature is the normalized declaration prefix.
    #[must_use]
    pub fn new(
        kind: Kind,
        name: String,
        start_line: usize,
        end_line: usize,
        fingerprint: [u8; 32],
        sketch: Vec<u64>,
        signature: String,
    ) -> Self { ... }
}
```

- [ ] **Step 2: Bump the codec**

In `Extract::encode`, change `block.push("symbols", "3")` to `"4"` and append `\t{}` with `hex(signature.as_bytes())` to the `symbol` line. In `decode`, require `"4"` and hex-decode the eighth field into `signature`. Reject a missing or non-hex field with `Error::Malformed("bad signature ...")`.

- [ ] **Step 3: Write the failing round-trip test**

In `crates/etymon-semantic/tests/symbols.rs`, add:

```rust
#[test]
fn an_extract_round_trips_the_signature() {
    let symbol = Symbol::new(Kind::Function, "parse".into(), 1, 3, [7; 32], vec![1, 2],
        "pub fn $ ( input : & str ) -> usize".into());
    let extract = Extract { language: "rust".into(), symbols: vec![symbol.clone()], links: vec![], imports: vec![], calls: vec![] };
    let decoded = Extract::decode(&extract.encode().unwrap()).unwrap();
    assert_eq!(decoded.symbols[0].signature, symbol.signature);
}

#[test]
fn a_version_3_extract_is_refused() {
    let bytes = b"symbols\t3\nlanguage\trust\ncount\t0\nlinks\t0\nimports\t0\ncalls\t0\n\n";
    assert!(Extract::decode(bytes).is_err());
}
```

- [ ] **Step 4: Run the tests to see them fail**

Run: `cargo test -p etymon-semantic --test symbols`
Expected: compile errors for the new field, then the round-trip fails until the codec is updated.

- [ ] **Step 5: Fix every `Symbol { .. }` literal**

Add `signature: String::new()` or a real value in the test helpers and the two extractors. `cargo check --workspace` lists them.

- [ ] **Step 6: Run the semantic tests**

Run: `cargo test -p etymon-semantic`
Expected: PASS.

- [ ] **Step 7: Commit**

```bash
git add crates/etymon-semantic crates/etymon-review crates/etymon-codegraph
git commit -m "feat(semantic): carry a normalized signature on every symbol (#35)"
```

---

### Task 2: Compute the signature in the extractors

**Files:**
- Modify: `crates/etymon-semantic/src/tokens.rs`
- Modify: `crates/etymon-semantic/src/tree.rs`
- Modify: `crates/etymon-semantic/src/rust.rs`
- Test: `crates/etymon-semantic/tests/signatures.rs` (new)

**Interfaces:**
- Produces: `pub(crate) fn signature(node: Node<'_>, source: &[u8], name: Option<Node<'_>>) -> String`
- Produces: `TreeSitter::version` returns 3 for `python|go|java`, 2 otherwise; `Rust::version` returns 4.
- Consumes: `Symbol.signature` from Task 1.

- [ ] **Step 1: Write the failing tests**

In `crates/etymon-semantic/tests/signatures.rs`:

```rust
use etymon_semantic::{Extract, for_path};
use std::path::Path;

fn signature(source: &str, path: &str, name: &str) -> String {
    let extract: Extract = for_path(Path::new(path)).unwrap().extract(source.as_bytes()).unwrap();
    extract.symbols.iter().find(|s| s.name == name).unwrap().signature.clone()
}

#[test]
fn a_rust_signature_excludes_the_body_and_the_name() {
    let sig = signature("pub fn parse(input: &str) -> usize {\n    input.len()\n}\n", "a.rs", "parse");
    assert_eq!(sig, "pub fn $ ( input : & str ) -> usize");
}

#[test]
fn a_python_signature_keeps_the_colon() {
    let sig = signature("def parse(x: int, y: int = 1) -> int:\n    return x + y\n", "a.py", "parse");
    assert!(sig.starts_with("def $ ( x : int , y : int = 1 ) -> int :"), "{sig}");
}

#[test]
fn a_go_method_signature_keeps_the_receiver() {
    let sig = signature("package p\nfunc (r *Reader) Parse(s string) error {\n\treturn nil\n}\n", "a.go", "Reader::Parse");
    assert!(sig.contains("( r * Reader ) $ ( s string ) error"), "{sig}");
}

#[test]
fn a_rename_keeps_the_signature() {
    let a = signature("fn a(x: i32) -> i32 { x }\n", "a.rs", "a");
    let b = signature("fn b(x: i32) -> i32 { x }\n", "a.rs", "b");
    assert_eq!(a, b);
}
```

- [ ] **Step 2: Run them to fail**

Run: `cargo test -p etymon-semantic --test signatures`
Expected: FAIL, signatures are empty.

- [ ] **Step 3: Implement `tokens::signature`**

Walk the children before the body. Find the body with `child_by_field_name("body")`, else the first child whose kind is in the body-kind list. Push leaf token text, `$` for the name node, skip comments, join with one space. If no body is found, walk the whole node. Add a unit test for the body-kind fallback.

- [ ] **Step 4: Use it in both extractors**

In `tree.rs`, pass `tokens::signature(definition.node, source, Some(definition.name_node))` into `Symbol::new`. In `rust.rs`, do the same for each symbol it builds. Bump the versions as in the Interfaces block.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p etymon-semantic`
Expected: PASS, including the existing multilang suite.

- [ ] **Step 6: Commit**

```bash
git add crates/etymon-semantic
git commit -m "feat(semantic): extract the declaration signature before the body (#35)"
```

---

### Task 3: Carry the signature through `Change` and the diff output

**Files:**
- Modify: `crates/etymon-semantic/src/compare.rs`
- Modify: `crates/etymon-semantic/src/conflicts.rs` (only the match arms; the verdict is Task 5)
- Modify: `crates/etymon-cli/src/semantic.rs`
- Modify: `crates/etymon-review/src/app.rs`
- Test: `crates/etymon-semantic/tests/diff.rs`
- Test: `crates/etymon-cli/tests/cli.rs`

**Interfaces:**
- Produces: `Change::Modified { symbol, path, signature_changed: bool, from_signature: String }`
- Produces: `Change::Shifted { symbol, from_path, from_name, to_path, similarity, signature_changed: bool, from_signature: String }`
- Consumes: `Symbol.signature` from Task 2.

- [ ] **Step 1: Write the failing semantic test**

In `tests/diff.rs`:

```rust
#[test]
fn a_parameter_change_is_a_signature_change() {
    let old = symbols("src/lib.rs", "pub fn parse(x: i32) -> i32 { x }", "parse");
    let new = symbols("src/lib.rs", "pub fn parse(x: i32, y: i32) -> i32 { x + y }", "parse");
    let changes = compare(&old, &new);
    let Change::Modified { signature_changed, from_signature, .. } = &changes[0] else { panic!("{changes:?}") };
    assert!(*signature_changed);
    assert!(from_signature.contains("x : i32"));
}

#[test]
fn a_body_change_is_not_a_signature_change() {
    let old = symbols("src/lib.rs", "pub fn parse(x: i32) -> i32 { x }", "parse");
    let new = symbols("src/lib.rs", "pub fn parse(x: i32) -> i32 { x + 1 }", "parse");
    let changes = compare(&old, &new);
    let Change::Modified { signature_changed, .. } = &changes[0] else { panic!("{changes:?}") };
    assert!(!*signature_changed);
}
```

- [ ] **Step 2: Run to fail**

Run: `cargo test -p etymon-semantic --test diff`
Expected: compile errors for the missing fields.

- [ ] **Step 3: Populate the fields in `compare`**

For `Modified`, use the leftover symbol's `signature` as `from_signature` and compare with `newer[index].1.signature`. For `Shifted`, use `still_leftover[old_index].1.signature`. `Moved`/`Renamed` stay unchanged.

- [ ] **Step 4: Update every match arm**

`semantic.rs` (`diff`, `change_json`, `change_target`, `ends`), `conflicts.rs` (`touches`), `etymon-review/src/app.rs`. The compiler lists them.

- [ ] **Step 5: Human and JSON output**

Human: for `Modified` with `signature_changed`, print `modified (signature)` and a second line `  {from_signature} → {symbol.signature}`. JSON: add `signature_changed`, `from_signature`, `to_signature` (the new symbol's). Keep `kind: "modified"`.

- [ ] **Step 6: Write the CLI test**

In `cli.rs`, add a test that commits `pub fn parse(x: i32) -> i32 { x }`, commits `pub fn parse(x: i32, y: i32) -> i32 { x + y }`, then asserts:

```rust
let human = stdout(&run(root, &["semantic-diff", &old, &new]));
assert!(human.contains("modified (signature)"), "{human}");
let json = json_stdout(&run(root, &["semantic-diff", &old, &new, "--json"]));
assert_eq!(json["changes"][0]["signature_changed"], true);
assert_eq!(json["changes"][0]["kind"], "modified");
```

- [ ] **Step 7: Run and commit**

Run: `cargo test -p etymon-semantic -p etymon-cli`
Expected: PASS.

```bash
git add crates/etymon-semantic crates/etymon-cli crates/etymon-review
git commit -m "feat(semantic): report signature changes in the diff (#35)"
```

---

### Task 4: `affected-tests --breaking`

**Files:**
- Modify: `crates/etymon-cli/src/main.rs`
- Modify: `crates/etymon-cli/src/semantic.rs`
- Test: `crates/etymon-cli/tests/cli.rs`

**Interfaces:**
- Produces: `pub fn affected_tests(old: &str, new: &str, breaking: bool, json_output: bool) -> Result<()>`
- Consumes: `Change.signature_changed` from Task 3.

- [ ] **Step 1: Add the flag**

In `Command::AffectedTests`, add:

```rust
/// Only follow signature changes and removals; a body-only edit breaks no caller.
#[arg(long)]
breaking: bool,
```

Pass it to `semantic::affected_tests`.

- [ ] **Step 2: Write the failing CLI test**

Commit `pub fn tokenize(input: &str) -> usize` and a test calling it. Then commit a body-only edit (`input.chars().count()`). Run `affected-tests --breaking old new`; assert the output has `0 signature change(s)` and no `tests/check.rs`. Then commit a signature change (`pub fn tokenize(input: &str, twice: bool) -> usize`) and assert the test is reported.

- [ ] **Step 3: Implement the filter**

In `affected_tests`, when `breaking` is true, keep only:

```rust
Change::Modified { signature_changed: true, .. }
| Change::Shifted { signature_changed: true, .. }
| Change::Removed { .. }
```

The removed symbol is seeded in the old graph, as today. Print `{n} breaking change(s)` instead of `{n} changed symbol(s)`.

- [ ] **Step 4: Run and commit**

Run: `cargo test -p etymon-cli --test cli affected_tests`
Expected: PASS.

```bash
git add crates/etymon-cli
git commit -m "feat(cli): let affected-tests follow only breaking changes (#35)"
```

---

### Task 5: `Verdict::Signature` in `conflicts`

**Files:**
- Modify: `crates/etymon-semantic/src/conflicts.rs`
- Modify: `crates/etymon-cli/src/semantic.rs`
- Test: `crates/etymon-semantic/tests/conflicts.rs`
- Test: `crates/etymon-cli/tests/cli.rs`

**Interfaces:**
- Produces: `Verdict::Signature`; `Touch { signature_changed: bool, signature: String }`
- Consumes: `Change.signature_changed` from Task 3.

- [ ] **Step 1: Write the failing test**

In `tests/conflicts.rs`, build a base `fn f(x: i32)`, ours `fn f(x: i32, y: i32)`, theirs `fn f(x: i64)` and assert:

```rust
assert_eq!(found[0].verdict, Verdict::Signature);
assert!(found[0].ours.contains("signature"), "{}", found[0].ours);
```

- [ ] **Step 2: Implement the verdict**

Add `Signature` to `Verdict`; `text_can_merge` stays false. In `touches`, record `signature_changed` and the new signature (the old one for `Removed`). In `verdict_against`:

```rust
if self.verb == "modified" && other.verb == "modified"
    && self.signature_changed && other.signature_changed
    && self.signature != other.signature
{
    Verdict::Signature
} else if ...
```

`detail` says `modified in {path} (signature)` when the flag is set.

- [ ] **Step 3: Make the CLI visible**

The existing `structural` partition already catches the new verdict. Add a signature count to the summary:

```
{structural} conflict(s) ({signatures} signature), {edited} both edited, {agreed} agreed
```

- [ ] **Step 4: CLI test**

Commit base, branch `ours` with a parameter added, branch `theirs` from base with a type changed, then `etymon conflicts ours theirs` contains `conflict` and `signature`.

- [ ] **Step 5: Run and commit**

Run: `cargo test -p etymon-semantic -p etymon-cli`
Expected: PASS.

```bash
git add crates/etymon-semantic crates/etymon-cli
git commit -m "feat(semantic): refuse two branches that changed one signature (#35)"
```

---

### Task 6: The lineage walk

**Files:**
- Modify: `crates/etymon-cli/src/semantic.rs` (expose helpers)
- Create: `crates/etymon-cli/src/lineage.rs`
- Modify: `crates/etymon-cli/src/main.rs` (`mod lineage;`)
- Test: `crates/etymon-cli/tests/cli.rs`

**Interfaces:**
- Produces in `semantic.rs`:
  - `pub(crate) fn collect_files_tree(repo, cache, tree, module_of, only: Option<&BTreeSet<Vec<u8>>>) -> Result<Vec<(String, String, Extract)>>`
  - `pub(crate) fn changed_paths_between(repo, before_tree, after_tree, memo: &mut HashMap<Oid, BTreeMap<Vec<u8>, Oid>>) -> Result<Vec<Vec<u8>>>`
  - `pub(crate) fn tree_of_commit(repo, commit) -> Result<Oid>`
  - `pub(crate) fn symbols_at_tree(repo, cache, tree) -> Result<Symbols>`
  - `pub(crate) fn extract_paths(repo, cache, tree, paths: &BTreeSet<Vec<u8>>) -> Result<Symbols>`
- Produces in `lineage.rs`:
  - `pub fn history(symbol: &str, rev: &str, path: Option<&str>, limit: usize, json_output: bool) -> Result<()>`
  - `pub fn blame(path: &str, rev: &str, limit: usize, json_output: bool) -> Result<()>`
  - `fn walk(repo: &Repo, cache: &Cache, start: Oid, path: &str, symbol: &Symbol, limit: usize) -> Result<Vec<Step>>`
  - `struct Step { commit: Oid, author: Identity, kind: StepKind, signature: bool, path: String, symbol: String, from_name: Option<String>, from_path: Option<String>, similarity: Option<f32> }`

- [ ] **Step 1: Refactor the helpers**

Turn `collect_files` into a tree-based function; keep `collect(repo, cache, commit)` as a wrapper that reads the commit's tree. Turn `changed_paths` into `changed_paths_between` on tree oids; keep the commit wrapper. Add `extract_paths` that flattens the tree once, filters `paths`, and reads only those extracts. `cargo test --workspace` must stay green.

- [ ] **Step 2: Write the failing CLI test**

```rust
#[test]
fn history_follows_a_rename_and_a_move() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), b"pub fn parse(x: i32) -> i32 {\n    x\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "add"]).status.success());
    fs::write(root.join("src/lib.rs"), b"pub fn tokenize(x: i32) -> i32 {\n    x\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "rename"]).status.success());
    fs::create_dir(root.join("src/parse")).expect("mkdir");
    fs::write(root.join("src/parse/mod.rs"), b"pub fn tokenize(x: i32) -> i32 {\n    x + 1\n}\n").expect("write");
    fs::write(root.join("src/lib.rs"), b"pub mod parse;\n").expect("write");
    assert!(run(root, &["commit", "-m", "move"]).status.success());

    let report = stdout(&run(root, &["history", "tokenize"]));
    assert!(report.contains("added"), "{report}");
    assert!(report.contains("renamed parse → tokenize"), "{report}");
    assert!(report.contains("moved src/lib.rs → src/parse/mod.rs"), "{report}");
}
```

- [ ] **Step 3: Implement `walk`**

Use the algorithm in the design: read the commit; for each parent, compute `changed_paths_between(parent_tree, current_tree)`; if `current_path` is unchanged, follow the parent without a step; otherwise read `extract_paths` for the changed paths in both trees, `compare`, find the change for the current symbol, emit a `Step`, and follow the change's old side. At a merge, take the first parent that has the symbol; if none, emit `added`. Stop at `Added` or a root. `limit` counts commits walked.

- [ ] **Step 4: Implement `history`**

Resolve `rev` (default `HEAD`). `symbols_at_tree` on the revision's tree; find symbols by `is_named`. If several and no `--path`, bail with `"{name} is declared in {a} and {b}; pass --path"`. Walk, then print one block per step:

```
commit {short} {author.name} <{author.email}> {format_time(author.time, author.tz)}
    {kind} {label} {path}
```

`format_time` is a small civil-time helper (Hinnant's days-to-civil) or the raw identity line; use the helper so the output is readable. JSON emits `{"symbol": ..., "revision": ..., "steps": [...]}` with `commit`, `author`, `kind`, `signature`, `path`, `symbol`, `from_name`, `from_path`, `similarity`.

- [ ] **Step 5: Implement `blame`**

Resolve the revision; `extract_paths` for the one file; for each symbol, `walk` and take the first step. Print `{kind} {name} {start}-{end} {short} {author} {time}`. JSON emits `{"path": ..., "revision": ..., "symbols": [...]}`.

- [ ] **Step 6: Run and commit**

Run: `cargo test -p etymon-cli --test cli history`
Expected: PASS.

```bash
git add crates/etymon-cli
git commit -m "feat(cli): follow a symbol through history and blame it (#36)"
```

---

### Task 7: `history` and `blame` commands, JSON and docs

**Files:**
- Modify: `crates/etymon-cli/src/main.rs`
- Modify: `docs/JSON.md`
- Create: `docs/LINEAGE.md`
- Modify: `CHANGELOG.md`

**Interfaces:**
- Consumes: `lineage::history`, `lineage::blame` from Task 6.

- [ ] **Step 1: Add the commands**

```rust
History {
    /// Symbol name, bare or qualified (`Parser::parse`).
    symbol: String,
    /// Revision to start from.
    #[arg(long, default_value = "HEAD")]
    rev: String,
    /// Disambiguate a name declared in more than one file.
    #[arg(long)]
    path: Option<String>,
    /// Maximum number of commits to walk; zero means no limit.
    #[arg(long, default_value_t = 0)]
    limit: usize,
},
Blame {
    /// File whose symbols are attributed.
    path: String,
    #[arg(long, default_value = "HEAD")]
    rev: String,
    #[arg(long, default_value_t = 0)]
    limit: usize,
},
```

Wire both the JSON and human dispatch.

- [ ] **Step 2: Write the JSON test**

`history tokenize --json` has `command: "history"`, `ok: true`, a `steps` array whose last element is `kind: "added"`; `blame src/lib.rs --json` has `command: "blame"` and a `symbols` array with `commit`, `author`, `start_line`.

- [ ] **Step 3: Document**

`docs/LINEAGE.md`: the two commands, the first-parent-that-has-the-symbol rule, the `--limit`, the attribution (commit author, not the log actor), and the known limit (per-symbol blame). `docs/JSON.md`: the two schemas. `CHANGELOG.md`: under Unreleased, `Added` entries.

- [ ] **Step 4: Run and commit**

Run: `cargo test -p etymon-cli --test cli`
Expected: PASS.

```bash
git add crates/etymon-cli docs CHANGELOG.md
git commit -m "docs(lineage): document history and blame (#36)"
```

---

### Task 8: Refactor the diff to tree oids and add `--worktree`

**Files:**
- Modify: `crates/etymon-cli/src/semantic.rs`
- Modify: `crates/etymon-cli/src/main.rs`
- Test: `crates/etymon-cli/tests/cli.rs`

**Interfaces:**
- Produces: `fn diff_trees(repo, cache, old_tree, new_tree, old_label, new_label, limit, noise, json) -> Result<()>`
- Produces: `fn worktree_trees(repo, base: Option<&str>) -> Result<(Oid, Oid)>`
- Produces: `pub fn diff(old, new, limit, noise, json)` keeps its signature and calls `diff_trees`.
- Consumes: `tree_of_commit`, `collect_files_tree`, `extract_paths` from Task 6.

- [ ] **Step 1: Refactor without changing output**

`diff` resolves the two commits, reads their trees, and calls `diff_trees`. `noise_files` takes tree oids. Run `cargo test -p etymon-cli --test cli semantic` and expect the existing tests to pass unchanged.

- [ ] **Step 2: Write the failing worktree test**

```rust
#[test]
fn semantic_diff_can_read_the_working_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), b"pub fn parse(x: i32) -> i32 {\n    x\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let before = stdout(&run(root, &["log", "--json"]));

    fs::write(root.join("src/lib.rs"), b"pub fn parse(x: i32, y: i32) -> i32 {\n    x + y\n}\n").expect("write");
    let report = stdout(&run(root, &["semantic-diff", "--worktree"]));
    assert!(report.contains("modified (signature)"), "{report}");

    let after = stdout(&run(root, &["log", "--json"]));
    assert_eq!(before, after, "the worktree diff wrote a log entry");
}
```

- [ ] **Step 3: Implement `worktree_trees`**

Inside a workspace (`Workspace::find(&std::env::current_dir()?)`), refuse `--base` and fold `workspace.changes()` onto the workspace base tree. At the root, resolve `--base` or `HEAD`, read the base tree, run `diff_reusing(repo.root(), Some(base_tree), repo.objects(), &known)` with the index stamps, and `fold(Some(base_tree), &changes, repo.objects())`. Return `(base_tree, worktree_tree)`.

- [ ] **Step 4: Wire the flag**

`Command::SemanticDiff` gains `#[arg(long)] worktree: bool` and `#[arg(long)] base: Option<String>`. When `worktree`, call `worktree_trees` and `diff_trees`, with `new_label = "worktree"`. JSON adds `"worktree": true` and `"base": <oid>`.

- [ ] **Step 5: Run and commit**

Run: `cargo test -p etymon-cli --test cli semantic`
Expected: PASS.

```bash
git add crates/etymon-cli
git commit -m "feat(cli): compare the working tree semantically (#37)"
```

---

### Task 9: `affected-tests --worktree`, docs and changelog

**Files:**
- Modify: `crates/etymon-cli/src/main.rs`
- Modify: `crates/etymon-cli/src/semantic.rs`
- Modify: `docs/SEMANTIC.md`
- Modify: `docs/JSON.md`
- Modify: `CHANGELOG.md`
- Test: `crates/etymon-cli/tests/cli.rs`

**Interfaces:**
- Consumes: `worktree_trees`, `diff_trees`, `affected_tests`.

- [ ] **Step 1: Add the flag**

`Command::AffectedTests` gains `#[arg(long)] worktree: bool` and `#[arg(long)] base: Option<String>`. When `worktree`, use `worktree_trees` and `diff_trees` to get the changes, then run the existing test walk.

- [ ] **Step 2: Write the failing test**

Commit `tokenize` and a test calling it; edit the working tree to change the signature; `affected-tests --worktree --breaking` reports `tests/check.rs`; edit only the body and it reports none.

- [ ] **Step 3: Document**

`docs/SEMANTIC.md` gains "The signature", "The working tree" and a `--breaking` paragraph. `docs/JSON.md` adds `signature_changed`, `from_signature`, `to_signature`, `worktree`, `base`. `CHANGELOG.md` lists the three features.

- [ ] **Step 4: Run the full checks and commit**

```bash
env -u ETYMON_NO_DAEMON cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
git add -A
git commit -m "feat(semantic): signature-aware impact, lineage and worktree view (#35, #36, #37)"
```

---

## Self-Review

- **Spec coverage:** Signature model (Tasks 1–2), signature diff (3), breaking impact (4), signature conflict (5), history/blame (6–7), worktree diff (8), worktree tests and docs (9). Every design goal has a task.
- **Type consistency:** `Change::Modified` and `Change::Shifted` carry `signature_changed`/`from_signature` in every task. `collect_files_tree`, `changed_paths_between`, `tree_of_commit`, `symbols_at_tree` and `extract_paths` are named the same in Tasks 6 and 8. `worktree_trees` returns `(Oid, Oid)` in both.
- **Review focus tests:** The extract round-trip covers a tab in a string literal (Task 1); the rename test covers name exclusion (Task 2); the body-only `--breaking` test covers the empty answer (Task 4); the history test covers a rename and a move (Task 6); the worktree test checks the log is unchanged (Task 8).
- **Proportion:** The plan is longer than the design because it pins the interfaces and tests; the code bodies are left to the implementer.
