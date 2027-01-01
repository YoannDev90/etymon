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

Names are qualified by the enclosing type, trait or module, so `Parser::new`
and a free `new` are told apart.

## Languages

Every language is read with tree-sitter. A grammar ships a `tags.scm` query that
names its declarations; `etymon-semantic` runs that query, then walks the tree for
calls and imports. The generic reader is in `tree.rs`; Rust keeps a hand-written
refinement because `impl` scopes are part of the language.

The built-in grammars are:

| Language | Extensions |
| --- | --- |
| Rust | `rs` |
| Python | `py`, `pyi` |
| JavaScript | `js`, `jsx`, `mjs`, `cjs` |
| TypeScript | `ts`, `mts`, `cts`, `tsx` |
| Go | `go` |
| Java | `java` |
| C | `c`, `h` |
| C++ | `cc`, `cpp`, `cxx`, `hh`, `hpp`, `hxx` |
| C# | `cs` |
| Ruby | `rb` |
| PHP | `php` |
| Bash | `sh`, `bash` |
| Lua | `lua` |
| Swift | `swift` |
| Scala | `scala`, `sc` |
| Zig | `zig` |
| Elixir | `ex`, `exs` |
| Haskell | `hs`, `lhs` |
| Dart | `dart` |
| Kotlin | `kt`, `kts` |
| Agda | `agda` |
| Julia | `jl` |
| OCaml | `ml`, `mli` |
| Verilog | `v`, `vh`, `sv`, `svh` |
| CSS | `css` |
| ERB / EJS | `erb`, `ejs` |
| HTML | `html`, `htm` |
| JSDoc | `jsdoc` |
| JSON | `json` |
| Regex | `regex` |

The last six are parsed and cached but produce no symbols: they have rules,
elements or keys, not declarations. The full audit against the tree-sitter
homepage is in [`LANGUAGES.md`](LANGUAGES.md).

A grammar outside this list needs one [`Language`](https://docs.rs/etymon-semantic)
value, not a new extractor: name, extensions, grammar function, and optionally its
`TAGS_QUERY` and fallback declarations. `for_path` then selects it by extension.
The fallback list carries the declarations a grammar's tags query does not name,
such as Zig functions and Scala values.

Extraction is deliberately syntactic. A same-file call is a link only when the
callee resolves to a symbol in the file; an imported bare name or a path that
starts at the crate root becomes a candidate that the repository pass may resolve.
Member calls through a variable are not guessed. Imports are parsed for the common forms of Python, JavaScript,
TypeScript, Java, C, C++, C#, Ruby, PHP, Go, Swift, Scala, Haskell, Dart, Kotlin
and Elixir; other grammars still produce symbols and same-file links, and can grow
import handling without changing the cache.

## The fingerprint

A hash of the node's tokens, with comments dropped and layout irrelevant. Two
things follow from what is left out:

- **Whitespace and comments do not count.** Reformatting a file changes no
  fingerprint, so nothing is reported.
- **The symbol's own name does not count.** A renamed function keeps its
  fingerprint, which is what lets a rename be reported as a rename instead of a
  removal plus an addition.

What the fingerprint does *not* survive is an edit to the body. That is what the
sketch is for.

## The sketch

Each symbol also carries the smallest token hashes of its body: a bottom-k sketch
of sixteen values.

Comparing two sketches estimates the Jaccard similarity of their token sets
without storing the sets themselves. The sample is the smallest hashes of the
union, which are exactly the ones both sketches are guaranteed to hold, so
membership is decidable from the sketches alone.

Below sixty percent similarity, or below eight distinct tokens, two symbols are not
paired: small symbols resemble each other by accident, and a getter looks like
every other getter.

## The signature

A symbol also carries the declaration prefix before its body, with comments
dropped, whitespace normalized, and its own name replaced by `$`:

```
pub fn $ ( input : & str ) -> usize
def $ ( x : int , y : int = 1 ) -> int :
func ( r * Reader ) $ ( s string ) error
```

For the same reasons as the fingerprint, a rename does not change the signature
and a body edit does not either. What does change it is a parameter, a return
type, a receiver, a qualifier or a default value: the part a caller depends on.

`semantic-diff` says `modified (signature)` and prints the old and new prefix.
JSON carries `signature_changed`, `from_signature` and `to_signature`.

The body is found by the grammar's `body` field, then by a short list of body
kinds (`block`, `statement_block`, `compound_statement`, `declaration_list`,
`field_declaration_list`, `class_body`, and so on). A grammar with neither, such
as Haskell or an arrow function with an expression body, keeps the whole
declaration as its signature, so an edit there is reported as a signature change.
A type's fields are its body: adding a struct field is a body change, not a
signature change.

## The cache

Extracts are stored under `.etymon/semantic/<language>-v<version>/<oid>`, keyed
by the blob identifier. The language separates bytes read two ways, and the
extractor version means a grammar upgrade cannot reuse an old answer.

Nothing has to invalidate them: the key is the hash of the content the extract
describes. A changed file is a different blob, so it is a different key, so the
stale entry is not stale, it is simply another entry. The worst that happens is
disk use, and that is a garbage collection problem, not a correctness problem.

### Tree summaries

Before extraction, the repository has to know which blobs a tree names. That
flattened tree is cached under `.etymon/trees-v<version>/<oid>` by
`etymon_repo::TreeCache`: path, blob and mode for every file, keyed by the tree
identifier and written recursively. When a new commit shares a subtree with an
old one, the shared subtree is read from its summary instead of being walked
again; only the trees on the path from the root to a changed file are read.

The summary is language-neutral and contains no source, so it never needs an
extractor version. It and the per-blob extract cache are independent: the summary
answers "which files and blobs", the blob cache answers "what the source says".
Both are caches. A missing or corrupt summary costs a tree walk, never an error.

## Comparing two revisions

`etymon semantic-diff <old> <new>` extracts every supported file of both trees,
then pairs symbols in three passes:

1. **by fingerprint**, which is the only exact signal that survives a change of
   file;
2. **by kind, path and name**, which turns a changed body into a modification;
3. **by similarity**, for whatever is left, which is the only way to recognise a
   symbol that moved *and* changed.

```
moved     function walk            src/lib.rs → src/walk.rs (81% similar)
modified  function render          src/lib.rs
added     module walk              src/lib.rs
```

Similarity pairs are assigned best first, so the order in which symbols are visited
never decides the answer.

Kind is part of the second key on purpose: `pub mod walk;` and `fn walk` share a
name, and pairing them would report a declaration as a modification of a function.

A modification whose declaration prefix moved is still a modification; the human
output marks it `modified (signature)` and JSON sets `signature_changed`.

## The working tree

`etymon semantic-diff --worktree [--base REV]` compares a base revision with the
working tree, without writing a commit or a log entry.

- At the repository root, it scans the working tree against `--base` or `HEAD`,
  reusing the index stamps when they are trusted, and builds the tree in memory.
- Inside a workspace, it refreshes the overlay from the daemon watcher when one
  is running, or with a full scan otherwise, and compares it with the
  workspace's own base. `--base` is refused there: the overlay is defined
  relative to that base.

A revision is a ref, an oid, or a Git-style chain (`HEAD~2^2`). The base commit is the `base` field of the JSON; the revision is `worktree`. The
objects the scan writes are ordinary unreferenced objects; `gc` removes them.

`etymon affected-tests --worktree [--base REV]` uses the same tree pair, so the
test selection sees the edit before it is committed. The `--breaking` filter
applies the same way.

## Noise

`etymon semantic-diff --noise` also reports the changed files whose difference is
not an edit:

- `whitespace`: the token sequence, the parse-tree shape and the comments are
  identical; only layout moved.
- `comments`: the token sequence and the parse-tree shape are identical; a
  comment changed.
- `reordered`: the same top-level declarations, with the same fingerprints,
  appear in a different order.

Added, removed and renamed files are never noise, and a file with a real body
edit is left to the symbol diff. Reordering is detected at the top level only:
permuting statements inside a function changes its fingerprint and is reported
as a modification. The parse-tree shape is part of the test because a token
sequence is blind to nesting: moving a statement into a block in an
indentation-sensitive language reorders control flow without moving a token, and
that is an edit, not layout. Without `--noise`, the output is unchanged.

## Links

A call is recorded when the callee resolves to a symbol declared in the same file:
`self.method()` and `Self::method()` to the enclosing impl, `Type::method`
verbatim, and a bare `name` to the enclosing impl first, then to the top level.
`Self` is certain inside an `impl`, so `Self::new()` is an edge and not a guess.

A method call through a receiver is resolved when the function states or makes the
type obvious: a parameter type, a `let` with a type, a `let` from `Type::new()` or
a unit-struct value. `parser.parse()` then becomes an edge to `Parser::parse`. A
receiver bound to two different types is dropped rather than guessed, and a
receiver whose type is not stated is still invisible: a wrong edge is worse than
no edge.

A call written inside a macro is read from the macro's token tree. `println!`,
`format!` and `vec!` hold tokens rather than expressions, so the scanner looks for
a name or a path followed by `(` in the tree and resolves it exactly like a normal
call. A macro name itself is not a call.

A bare name that the file cannot resolve is not dropped: it is kept as a candidate,
and a repository pass tries again through the file's `use` declarations. A call
written as a path from the crate root (`crate::parse::tokenize()`,
`super::helper()`, `self::sibling()`) is kept the same way, and the repository pass
reads the path once, relative to the calling module. There is no package-name
fallback for a call: an import can fall back because a `use` says the name came
into scope, while a call path says exactly where it goes. That is the only reason
the extract stays per-blob: one blob cannot see another, and guessing an edge from
one file alone would be inventing one.

The same rule covers Python, Go and Java. A call written through an imported
module, package or class (`pkg.mod.fn()`, `pkg.Fn()`, `Helper.run()`) is kept as a
qualified candidate; the repository pass replaces the first segment with the
import path once and resolves the exact target. `self.method()` and
`this.method()` resolve to the enclosing type when the file declares the method.
A receiver whose type is not stated (`obj.method()`) is dropped, not guessed. A
local declaration that shadows an import is not modeled; the import is trusted. A
Go file belongs to its directory's package and a Java file to its package, so the
module is the directory, not the file stem; a JVM source root (`src/main/java`,
`src/test/java`, and the Kotlin, Scala and Groovy equivalents) is dropped before
the package path.

Each file is given the module it stands for (`src/lib.rs` is `crate`,
`src/parse.rs` is `crate::parse`), and every symbol of the repository is indexed
under `module::name`. A candidate `tokenize` in a file that says
`use crate::tokenize;` becomes an edge to the `tokenize` of the crate root.
`self::`, `super::` and aliases are followed; a glob is not.

What remains is a type-checking problem, not a parsing one: a receiver whose type
comes from a field, a trait object, a generic bound or a function return type that
does not name its type. Those calls stay candidates or disappear; no edge is
invented for them.

```
$ etymon callers tokenize
parse                        src/lib.rs:6

$ etymon impact tokenize
parse                        src/lib.rs:6
render                       src/lib.rs:10
main                         src/lib.rs:14
```

`callers` lists direct callers. `impact` walks the reverse graph breadth first, so
the output is ordered by distance: what breaks first, then what breaks next.

## Choosing tests

`etymon affected-tests OLD NEW` answers the question a change asks: which test
files can it reach?

```sh
$ etymon affected-tests HEAD~1 HEAD
base 1b2c...
revision 9a8f...
3 changed symbol(s), 1 test file(s)
tests/check.rs  checks
```

The command takes the semantic diff between the two revisions, then walks the
reverse call graph from every changed symbol. A `Test` edge counts like a call, so
a test that calls a helper that calls the changed function is still reached. A
symbol removed by the change is looked up in the older graph, because that is the
only revision where its callers exist. Only test files present in the newer
revision are reported: a deleted test is not a test to run.

`tests/` is the test boundary. Unit tests inside a source file are part of that
file's symbols and call graph, but they are not reported as a separate test file.

`--breaking` narrows the answer to the changes that break a caller: a modified or
shifted symbol whose signature changed, and a removed symbol. A body-only edit
still changes the symbol but no caller's call, so it is not followed. The summary
says `N breaking change(s)`.

The JSON form is described in `docs/JSON.md`.

## One symbol becoming several

A split is the one shape the comparator cannot reach by pairing: `handle` becoming
`parse` and `apply` is a removal plus two additions, because neither half is the
whole function. `compare` runs one last pass over what no earlier pass could
explain and reports `Change::Split`, and the reverse as `Change::Joined`, which is
filed under the symbol that is there now.

The measure is containment, not the Jaccard similarity used for a shift: two
halves of a function hold twice as many tokens as the function did, and Jaccard
punishes a bigger right-hand side, so the parts could never add up. Containment
asks how much of the original the parts explain.

The bar is deliberately higher than "above the threshold". When one part already
explains most of the original — which is what a rename plus a rewrite looks like —
the remaining parts have to explain at least half of what that part left over.
Text that merely shares vocabulary does not, which is the negative case in
`crates/etymon-semantic/tests/composition.rs`.

Detection is a heuristic, and that is a decision rather than an omission. A stable
identifier carried in the extract would be exact, but it would make the extract for
one blob depend on another file's symbols, and per-blob purity is what the cache
and every parallel pass rest on. A wrong split is worse than a missing one, so the
detector only claims what the sketches add up to; the extract codec stays at 4.

What follows a split: `semantic-diff` prints `split (2 parts)` and lists the parts;
`history` on either part follows it back to the symbol it came from, so the lineage
does not start again at the split; `affected-tests` walks the reverse graph from
every part and from the symbol that went away; `conflicts` files one touch per part,
so two branches that split the same function meet on the base symbol; and the review
screen shows the parts and the coverage. The ownership evaluator judges every path a
part lands in, not only the one the change is filed under.

`benches/semantic-corpus.sh` prints the labelled corpus, which now has a split case.

## Renames that are not renames

Fingerprints leave the name out, so that a renamed function keeps its fingerprint.
Three functions with the same body therefore share one, and pairing them by
fingerprint alone rotates the names: editing the first body looked like a chain of
renames and a removal.

A fingerprint that is ambiguous on either side is now left to the name pass, which
knows the symbol by where it is and what it is called. The unique fingerprint still
carries a rename across a file.

## Conflicts

```
etymon conflicts <ours> <theirs> [--base <rev>]
```

A line-based merge compares two hunks of text. It cannot see that one branch renamed
a function while the other edited its body, because after the rename there is
nothing left to line up: Git merges both, silently, and the result does not compile.

Comparing against the common ancestor symbol by symbol does see it.

```
base 76de0164b8a837691b5bc3e788aac6c5b021dea51a9c3085922e738815203183

conflict  function parse
          ours    modified in src/lib.rs
          theirs  renamed parse → tokenize in src/lib.rs

1 conflict, 0 agreed
```

Every change each branch made is turned into a touch: where the symbol was in the
ancestor, where it is now, what happened, and the fingerprint of the result. Two
touches are the same change when the verb, the new identity and the fingerprint all
match, which is what makes a change both branches made identically "agreed" rather
than a conflict.

What is reported:

| ours | theirs | verdict |
|---|---|---|
| modified | modified, other body | conflict |
| renamed | modified | conflict |
| moved | modified | conflict |
| removed | modified | conflict |
| added | added, other body | conflict |
| removed | removed | agreed |
| modified | modified, same body | agreed |
| modified, signature | modified, other signature | conflict (signature) |
| anything | nothing | not reported |

The ancestor is found with `merge_base`; `--base` overrides it when the branches
share no history.

`integrate` refuses a merge when the analysis finds a structural conflict, even
though the text merge would succeed: the tree it produced would not compile. `--force`
merges anyway, and says the tree may not compile.

It does not refuse `both edited`: two branches editing the same function in different
places is what a text merge is good at, and second-guessing it there would make the
command useless.

A `signature` conflict is both branches changing the declaration prefix to
different shapes. The detail says `modified in src/lib.rs (signature)`. The text
merge could combine the bodies, but each side's callers were written for a
different prefix, so `integrate` refuses it with the structural conflicts.

## Measuring moves and renames

The hand-labelled corpus is in `crates/etymon-semantic/tests/corpus.rs` and its
method and current figures are in `docs/BENCHMARKS.md`. Run it with:

```sh
benches/semantic-corpus.sh
```

The test prints precision, recall and exact classification and fails if they
regress below the baseline. Labels are written by hand in the test: the corpus
is ground truth, not a second implementation of the matcher.
