# Semantic lineage, signatures and the worktree view

## Intent

Etymon can compare two revisions and can answer what reaches a symbol in one
revision. It cannot say what a symbol's history is, and it cannot say whether a
change to a symbol is a change to its *signature* — the part callers depend on.
Both are things a version control system that understands code should answer, and
both matter more when many agents edit the same repository.

The project's own objective calls this "lineage, not just snapshots". The
semantic layer currently stops at snapshots.

## Goals

1. **Signature-aware impact.** A symbol carries a normalized signature. A diff
   says when the signature changed, not only that the body changed. `affected-tests`
   can restrict itself to changes that break callers.
2. **Symbol history and blame.** `etymon history <symbol>` follows a symbol through
   commits, moves and renames. `etymon blame <path>` attributes each symbol to the
   commit that last changed it.
3. **Working-tree semantic view.** `etymon semantic-diff --worktree` and
   `etymon affected-tests --worktree` compare the working tree (or a workspace
   overlay) with a base revision, without committing.

## Non-goals

- A full semantic three-way merge. `conflicts` already refuses the structural
  cases; this work only adds the signature case.
- Type-shape signatures. A struct's fields are its body, so a field change is
  reported as a body change, not a signature change.
- Cross-file type inference. The extractor's existing limits stand.
- A full-DAG history. The walk follows the first parent that still has the symbol,
  which is the mainline a reader expects. A side branch is visible when the symbol
  was introduced there and merged.
- An incremental per-file blame. Blame walks each symbol separately; the extract
  and tree caches make it affordable, and a `--limit` bounds it.

## Constraints

- No new dependencies. MSRV 1.89. `unsafe` stays denied.
- The extract cache and the portable `semantic-<language>` artifacts are derived
  data: bump their version so an old extract is a miss, never a wrong answer.
- The extract encoding is canonical and versioned. A new field bumps the extract
  version; an older reader refuses it rather than guessing.
- Human output and JSON schema are additive. Existing field names and the
  envelope stay.
- Every change references an issue and lands in small commits.

## Design

### The signature

`Symbol` gains `signature: String`: the declaration prefix before the body, with
comments removed, whitespace normalized, and the symbol's own name replaced by
`$`. Examples:

```
pub fn $ ( input : & str ) -> usize
def $ ( x , y ) -> int :
func ( r $ ) Parse ( input string ) error
```

The name is replaced so a rename does not look like a signature change, the same
reason the fingerprint leaves it out. The body is excluded so a body edit does not
look like a signature change. The placeholder is rendered back as the symbol's
short name for display.

The body is found by `child_by_field_name("body")`, then by a short list of known
body kinds (`block`, `statement_block`, `compound_statement`, `declaration_list`,
`field_declaration_list`, `class_body`, `interface_body`, `enum_body`,
`function_body`, `body_statement`, `do_block`). When neither finds one, the whole
declaration is the signature; this is the Haskell/arrow-function limit.

`Extract::encode` becomes `symbols: 4` and appends the signature as hex on each
`symbol` line, so a tab or a newline inside a string literal cannot break the
line format. The extractor versions move to Rust 4, Python/Go/Java 3, everything
else 2. The cache key and the artifact key already carry that version.

### Signature-aware comparison

`Change::Modified` gains `signature_changed: bool` and `from_signature: String`.
`Change::Shifted` gains the same pair, because a move with an edit can change the
signature too. `Moved` and `Renamed` are paired by fingerprint, which includes the
signature, so their signature is unchanged by construction.

`semantic-diff` prints `modified (signature)` and a second line with
`old → new`; JSON adds `signature_changed`, `from_signature`, `to_signature`.

`affected-tests --breaking` starts only from `Modified`/`Shifted` with a changed
signature and from `Removed`. A body-only edit runs no caller-breaking test; a
removed symbol's callers no longer compile. Renames and moves are left to
`conflicts`, which sees both branches.

`conflicts` gains `Verdict::Signature`: both sides modified the same symbol and
both changed its signature to different values. `text_can_merge` is false, so
`integrate` refuses it. One side changing the signature and the other editing the
body stays `BothEdited`; a text merge can usually combine them.

### Lineage

`etymon history <symbol> [--rev REV] [--path PATH] [--limit N] [--json]` walks
back from `REV` (default `HEAD`). At each commit it compares the symbol with the
parent's version and reports one step:

```
added | modified | modified (signature) | renamed A → B | moved p → q | shifted (N% similar)
```

The walk stops at `added` or at the root. At a merge it follows the first parent
that still contains the symbol; when neither parent does, the merge added it.

`etymon blame <path> [--rev REV] [--limit N] [--json]` lists every symbol in the
file at `REV` with the commit, author and time of its last change. It is the first
step of the same walk, per symbol.

The walk reads only the paths that changed between the two trees. The tree cache
answers which paths those are; the extract cache answers the symbols. A symbol
whose file is byte-identical to the parent's is unchanged and the commit is
skipped without reading it.

Attribution uses the commit's author, not the daemon's `Entry.actor`: a commit can
be made offline, and the author is the identity every path records. The log actor
stays available for a later "which agent" view.

### The worktree view

`semantic-diff` and `affected-tests` gain `--worktree [--base REV]`. The base is
`HEAD` at the repository root and the workspace base inside a workspace; an
explicit `--base` inside a workspace is refused because the overlay is relative to
its own base.

At the root, the working tree is scanned with the same `diff_reusing`/`fold` path
a commit uses; no log entry and no ref is written. Inside a workspace, the
overlay is folded onto its base. The result is a tree object, so the existing
symbol diff runs unchanged. The new side is labelled `worktree`; JSON adds
`"worktree": true` and the base oid.

The review screen stays commit-only in this change. The two commands deliver the
question an agent asks before committing; a screen over a tree can follow.

## Approaches considered

- **History as a derived artifact** (a per-commit symbol index published to the
  artifact store) versus **walking on demand through the caches**. On-demand is
  enough: the tree and extract caches already make an unchanged commit free, and
  it needs no new artifact kind or invalidation rule. The artifact route can come
  later if a query is hot.
- **Signature as a parsed AST subtree** versus **a normalized token string**. The
  string is smaller, survives every grammar, and compares exactly; an AST subtree
  would need a canonical encoding per language for no extra answer.
- **Worktree by a temporary commit** versus **a tree object**. A temporary commit
  would need a ref or an unreachable object and could leak into `log`/`gc`; a tree
  is the same content with no history.
- **Blame per symbol** versus **a single file-history walk**. Per symbol is the
  simple correct version; the caches make it acceptable, and the plan leaves the
  file-history walk as a later optimization.

## Success

- `semantic-diff` distinguishes a signature change from a body change in human and
  JSON output.
- `affected-tests --breaking` reports a test for a signature change and none for a
  body-only edit.
- `conflicts` reports "both changed the signature" and `integrate` refuses it.
- `history` follows a rename and a move and ends at `added`.
- `blame` names the last commit for each symbol.
- `semantic-diff --worktree` shows an uncommitted change and writes no log entry.
- `cargo test --workspace`, `fmt`, `clippy` and `cargo deny` stay green.
