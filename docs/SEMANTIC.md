# Symbols

The repository never needs this. A file whose language has no extractor, or whose
parse fails, is still a file: it commits, merges and checks out like any other.
What extraction buys is the ability to say *this function moved* instead of *these
lines changed*.

## What a symbol is

A declaration found in a blob, with the lines it spans and a fingerprint:

```
struct    Parser                                  1-3
impl      Parser                                  5-9
method    Parser::new                             6-8
function  walk                                   11-13
```

Names are qualified by the enclosing `impl`, `trait` or `mod`, so `Parser::new`
and a free `new` are told apart.

Rust is read with tree-sitter, which gives a real tree rather than a regular
expression, and leaves the door open for other languages.

## The fingerprint

A hash of the node's tokens, with comments dropped and layout irrelevant. Two
things follow from what is left out:

- **Whitespace and comments do not count.** Reformatting a file changes no
  fingerprint, so nothing is reported.
- **The symbol's own name does not count.** A renamed function keeps its
  fingerprint, which is what lets a rename be reported as a rename instead of a
  removal plus an addition.

What the fingerprint does *not* survive is an edit to the body. A function that
moves and changes at the same time is reported as a removal and an addition. That
is the honest limit of exact matching, and the next step is similarity rather than
equality.

## The cache

Extracts are stored under `.etymon/semantic/<oid>`, keyed by the blob identifier.

Nothing has to invalidate them: the key is the hash of the content the extract
describes. A changed file is a different blob, so it is a different key, so the
stale entry is not stale, it is simply another entry. The worst that happens is
disk use, and that is a garbage collection problem, not a correctness problem.

## Comparing two revisions

`etymon semantic-diff <old> <new>` extracts every supported file of both trees,
then pairs symbols:

1. by fingerprint, which is the only signal that survives a change of file;
2. then by kind, path and name, which turns a changed body into a modification.

```
moved     function walk            src/lib.rs → src/walk.rs
modified  function render          src/lib.rs
added     module walk              src/lib.rs
```

Kind is part of the second key on purpose: `pub mod walk;` and `fn walk` share a
name, and pairing them would report a declaration as a modification of a function.
