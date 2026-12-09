<!-- etymon-source: concepts/semantic-index.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

The repository does not need the semantic index to store history. A file whose
language has no extractor, or whose parse fails, still commits, merges and checks
out. Extraction buys the ability to say *this function moved* instead of *these
lines changed*.

## What a symbol is

A declaration found in a blob, with the lines it spans and a fingerprint:

```text
struct    Parser        1-3
impl      Parser        5-9
method    Parser::new   6-8
function  walk         11-13
```

Names are qualified by the enclosing type, trait or module, so `Parser::new` and
a free `new` are told apart.

## Languages

Every language is read with tree-sitter. A grammar ships a `tags.scm` query that
names its declarations; `etymon-semantic` runs that query, then walks the tree for
calls and imports. Rust keeps a hand-written refinement because `impl` scopes are
part of the language.

The built-in grammars cover Rust, Python, JavaScript, TypeScript, Go, Java, C,
C++, C#, Ruby, PHP, Bash, Lua, Swift, Scala, Zig, Elixir, Haskell, Dart, Kotlin,
Agda, Julia, OCaml and Verilog/SystemVerilog. CSS, ERB/EJS, HTML, JSDoc, JSON and
Regex are parsed and cached but produce no symbols: they have rules, elements or
keys, not declarations.

A grammar outside the list needs one `Language` value, not a new extractor: name,
extensions, grammar function, and optionally its `TAGS_QUERY` and fallback
declarations. `for_path` then selects it by extension.

## The fingerprint

A hash of the node's tokens, with comments dropped and layout irrelevant. Two
things follow:

- whitespace and comments do not count, so reformatting reports nothing;
- the symbol's own name does not count, so a rename keeps its fingerprint and is
  reported as a rename, not a removal plus an addition.

A body edit changes the fingerprint. That is what the sketch is for.

## The sketch

Each symbol carries the smallest token hashes of its body: a bottom-k sketch of
sixteen values. Comparing two sketches estimates the Jaccard similarity of their
token sets without storing the sets. Below sixty percent similarity, or below
eight distinct tokens, two symbols are not paired: small symbols resemble each
other by accident.

## The cache

Extracts are stored under:

```text
.etymon/semantic/<language>-v<version>/<oid>
```

The key is the blob identifier. The language separates bytes read two ways, and
the extractor version means a grammar upgrade cannot reuse an old answer. A
changed file is a different blob, so it is a different key; the old entry is not
stale, it is simply another entry.

Tree summaries are cached under `.etymon/trees-v<version>/<oid>` by
`etymon_repo::TreeCache`: path, blob and mode for every file, keyed by the tree
identifier. A shared subtree is read from its summary instead of being walked
again. Both caches are caches: a missing or corrupt one costs a tree walk, never
an error.

Extraction is per blob and pure. Anything that needs another file (an import, a
module path) happens at query time in the CLI. A per-blob cache must never hold an
answer that depends on a file it has not read.

## Comparing two revisions

```sh
etymon semantic-diff <old> <new>
```

The command extracts every supported file of both trees, then pairs symbols in
three passes:

1. **by fingerprint**, the only exact signal that survives a change of file;
2. **by kind, path and name**, which turns a changed body into a modification;
3. **by similarity**, for whatever is left, the only way to recognize a symbol
   that moved and changed.

```text
moved     function walk      src/lib.rs → src/walk.rs (81% similar)
modified  function render    src/lib.rs
added     module walk        src/lib.rs
```

Similarity pairs are assigned best first, so visit order never decides the answer.
Kind is part of the second key on purpose: `pub mod walk;` and `fn walk` share a
name, and pairing them would report a declaration as a modification of a function.

## The call graph

A call is recorded when the callee resolves to a symbol declared in the same file:
`self.method()` and `Self::method()` to the enclosing impl, `Type::method`
verbatim, and a bare `name` to the enclosing impl first, then to the top level.

A call through a variable is dropped. The extractor cannot tell what type the
variable holds, and a wrong edge is worse than no edge. A bare name the file
cannot resolve is kept as a candidate, and a repository pass tries again through
the file's `use` declarations. A call written as a path from the crate root
(`crate::parse::tokenize()`, `super::helper()`) is kept the same way and resolved
by reading the path once; unlike an import it gets no package-name fallback,
because a call path says exactly where it goes. That is why the extract stays per
blob: one blob cannot see another.

Each file is given the module it stands for (`src/lib.rs` is `crate`,
`src/parse.rs` is `crate::parse`), and every symbol is indexed under
`module::name`. A candidate `tokenize` in a file that says `use crate::tokenize;`
becomes an edge to the `tokenize` of the crate root. `self::`, `super::` and
aliases are followed; a glob is not.

Two limits matter:

- a call inside a macro is read from the macro's token tree, so `vec![helper()]`
  is followed but a call assembled by a `macro_rules!` expansion is not;
- a call through a trait object or a dynamically dispatched method is not
  resolved unless the syntax names the type.

An empty impact therefore means "nothing this repository's extractor can follow",
not "nothing".

## Test files

Test files are not part of the symbol index: `module_of` skips `tests/`. The call
graph still reads them, with module names `test::<path>` and an import whose first
segment is a package name tried as `crate::`. That is how a change reaches its
tests.

## Querying

```sh
etymon symbols src/lib.rs
etymon callers parse
etymon impact parse
etymon map HEAD --json
etymon map HEAD --around parse --depth 3 --direction callers
etymon map --changed <old> <new>
etymon conflicts main feature
```

`callers` lists direct callers. `impact` walks the call graph and lists every
symbol a change could reach, nearest first, marking tests. `map` exports the
whole graph or a focused neighbourhood. `conflicts` compares what two branches
did to the same symbols, using the same symbol model.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
