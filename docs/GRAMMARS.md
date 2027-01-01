# Grammars that are not compiled in

`docs/LANGUAGES.md` records the audit of what is compiled in: 31 tree-sitter
grammars, plus the hand-written Rust reader. This page is the other half — the
register of what a repository might hold and Etymon cannot read today, with what it
would take to add it, so that a session does not have to re-derive any of it from
crates.io.

The data lives in `docs/grammars.toml` and the list below is rendered from it, so
edit the file and re-render rather than the page:

```sh
ETYMON_WRITE_DOCS=1 cargo test -p etymon-semantic --test register
```

Versions move; `checked` in the file is the date they were read from
<https://crates.io>, so a stale answer is visible rather than plausible. Three tests
keep it true: the page must be what the file renders, a crate named in the file must
not already be in `crates/etymon-semantic/Cargo.toml` (adding a grammar moves its
entry into `docs/LANGUAGES.md`), and the count of compiled-in grammars stated here
must equal `LANGUAGES.len()`.

## Adding one

1. `crates/etymon-semantic/Cargo.toml`: `tree-sitter-<name> = "<version>"`. Pin the
   minor version, as every other grammar here does; a grammar change is a cache
   change.
2. `crates/etymon-semantic/src/tree.rs`: a `pub static <NAME>: Language` with its
   name (the value `.etymon/semantic/<name>-v<version>/` uses), its extensions, its
   grammar function, its `TAGS` (`include_str!` of the crate's `queries/tags.scm`),
   and its wrappers and fallbacks when the grammar has no tags. Add it to
   `LANGUAGES`, and add the extension to `for_path`.
3. `crates/etymon-semantic/src/tree.rs`, `TreeSitter::version`: bump the language's
   extractor version. The semantic cache is keyed by it, and an extract produced by
   an older grammar must not survive.
4. `crates/etymon-semantic/tests/multilang.rs`: one real snippet that has to produce
   symbols, and one call that has to resolve, so the grammar is exercised rather
   than registered.
5. `docs/LANGUAGES.md`: the row, with what is extracted.
6. `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo fmt --all`, `cargo deny check`. Then move the entry out of this page.

## Three obstacles

Each entry below is one line of facts in the same order — crate, version, licence,
extensions — and the groups are the obstacles.

**No `queries/tags.scm`.** The generic extractor reads declarations from it. A
grammar without one is not unusable: `Language` takes wrappers and fallbacks, and the
walk still finds calls and imports inside whatever it is told is a declaration. It is
code to write rather than a dependency to add, which is why those entries have their
own group.

**No link to tree-sitter 0.25.** A grammar that depends on `tree-sitter-language`
exposes `LANGUAGE: LanguageFn`, which this crate's 0.25 accepts and converts. A
grammar that pins its own `tree-sitter` (0.20 to 0.22) cannot be linked at all: its
`Language` is a value of a *different* crate version, and Cargo will build both. The
entries whose manifest declares neither need a look before anything is written — some
of them expose `LANGUAGE` anyway and only pin the old crate for their tests.

**Licence.** `deny.toml` allows MIT, Apache-2.0 (and its LLVM exception), BSD-2 and 3
Clause, CDLA-Permissive-2.0, ISC, MPL-2.0, Unicode-3.0, Unlicense and Zlib.
`cargo deny check` fails the build on anything else, so an entry that is marked with
its licence needs that decision before it needs a line of code.

A fourth thing is not a group because it is rare: a language named by *file name*
rather than by extension — `Dockerfile`, `Makefile`, `CMakeLists.txt`, `BUILD`,
`WORKSPACE`. `for_path` matches extensions today, so those need a name rule there
first, and their entries say so.

## The register

Grouped by what it takes, because that is the first question a reader has. Inside a
group the order is alphabetical.

<!-- register:start -->
73 languages, checked 2026-12-31. 16 addable today, 36 whose declarations would be
written by hand, 10 whose link to tree-sitter 0.25 comes first, 8 that would be
parsed with nothing to index, and 3 with no crate at all.

### Addable as they stand (16)

These ship `queries/tags.scm` and link against `tree-sitter-language`, so adding one is
a dependency, a `Language` value and a row in `docs/LANGUAGES.md`.

- **Apex** — `tree-sitter-sfapex` 3.0.2, MIT, `cls, trigger` (Salesforce Apex, with SOQL in the same crate)
- **Common Lisp** — `tree-sitter-commonlisp` 0.4.1, MIT, `lisp, lsp, cl`
- **D** — `tree-sitter-d` 0.8.2, MIT, `d`
- **Elm** — `tree-sitter-elm` 5.9.4, MIT, `elm`
- **Emacs Lisp** — `tree-sitter-elisp` 1.7.2, MIT, `el`
- **F#** — `tree-sitter-fsharp` 0.3.13, MIT, `fs, fsi, fsx`
- **Fortran** — `tree-sitter-fortran` 0.6.0, MIT, `f, f90, f95, f03, for`
- **Gleam** — `tree-sitter-gleam` 1.0.0, Apache-2.0, `gleam`
- **Jinja** — `tree-sitter-jinja-dialects` 0.1.1, MIT, `jinja, jinja2, j2, njk, twig`
- **Jsonnet** — `tree-sitter-jsonnet` 0.1.1, MIT, `jsonnet, libsonnet`
- **Nix** — `tree-sitter-nix` 0.3.0, MIT, `nix`
- **Protobuf** — `tree-sitter-proto` 0.6.1, MIT, `proto`
- **R** — `tree-sitter-r` 1.3.0, MIT, `r, R`
- **Racket** — `tree-sitter-racket` 0.25.0, MIT, `rkt, rktl`
- **Solidity** — `tree-sitter-solidity` 1.2.13, MIT, `sol`
- **VB.NET** — `tree-sitter-vbnet` 1.1.1, MIT, `vb`

### Declarations written by hand (36)

No `queries/tags.scm` in the crate and none in its repository either — every one of
these was checked — so the query is written here, from `node-types.json`. WGSL took
four lines; the work is finding the declaration nodes, not the syntax.

- **Ada** — `tree-sitter-ada` 0.9.2, MIT, `adb, ads`
- **Angular templates** — `tree-sitter-angular-html` 1.2.1, MIT, `html` (parses HTML, which is already registered)
- **Astro** — `tree-sitter-astro-next` 0.1.1, MIT or Apache-2.0, `astro`
- **Batch** — `tree-sitter-batch` 0.11.1, MIT, `bat, cmd`
- **Bicep** — `tree-sitter-bicep` 1.1.0, MIT, `bicep`
- **Clojure** — `tree-sitter-clojure` 0.1.0, MIT, `clj, cljs, cljc`
- **CMake** — `tree-sitter-cmake` 0.7.7, MIT, `cmake, CMakeLists.txt` (`CMakeLists.txt` is a name, not an extension)
- **Crystal** — `tree-sitter-crystal` 0.1.0, MIT, `cr`
- **CUDA** — `tree-sitter-cuda` 0.21.2, MIT, `cu, cuh`
- **Delphi / Pascal** — `tree-sitter-pascal` 0.10.2, MIT, `pas, dpr, pp`
- **Devicetree** — `tree-sitter-devicetree` 0.15.0, MIT, `dts, dtsi`
- **Dockerfile** — `tree-sitter-containerfile` 0.9.2, MIT, `Dockerfile, Containerfile` (`Dockerfile` is a name, not an extension)
- **Erlang** — `tree-sitter-erlang` 0.23.0, MIT, `erl, hrl`
- **GLSL** — `tree-sitter-glsl` 0.2.0, MIT, `glsl, vert, frag, geom, comp`
- **GraphQL** — `tree-sitter-graphql` 0.3.1, MIT, `graphql, gql`
- **Groovy** — `tree-sitter-groovy` 0.1.2, MIT, `groovy, gradle`
- **Handlebars** — `tree-sitter-handlebars` 0.1.0, MIT, `hbs, handlebars`
- **HCL / Terraform** — `tree-sitter-hcl` 2.0.0, Apache-2.0, `tf, tfvars, hcl`
- **HLSL** — `tree-sitter-hlsl` 0.2.0, MIT, `hlsl, fx, fxh`
- **Make** — `tree-sitter-make` 1.1.1, MIT, `mk, Makefile` (`Makefile` is a name, not an extension)
- **MATLAB** — `tree-sitter-matlab` 1.3.6, MIT, `m` (`m` is also Objective-C's)
- **Nickel** — `tree-sitter-nickel` 0.6.0, MIT, `ncl`
- **Nim** — `tree-sitter-nim` 0.1.0, MIT, `nim`
- **Objective-C** — `tree-sitter-objc` 3.0.2, MIT, `m, mm` (`m` is also MATLAB's)
- **Odin** — `tree-sitter-odin` 2.0.0, MIT, `odin`
- **Perl** — `tree-sitter-perl` 1.1.2, MIT, `pl, pm` (`pl` is also Prolog's)
- **PowerShell** — `tree-sitter-powershell` 0.26.6, MIT, `ps1, psm1`
- **Prolog** — `tree-sitter-prolog` 0.1.0, MIT, `pl, pro` (`pl` is also Perl's)
- **Scheme** — `tree-sitter-scheme` 0.25.0, MIT, `scm, ss`
- **SQL** — `tree-sitter-sequel` 0.3.13, MIT, `sql` (generic SQL; `tree-sitter-mssql` and `tree-sitter-snowflake` ship tags but are one dialect each)
- **Starlark** — `tree-sitter-starlark` 1.3.0, MIT, `bzl, BUILD, WORKSPACE` (`BUILD` and `WORKSPACE` are names, not extensions)
- **Svelte** — `tree-sitter-svelte-next` 0.1.1, MIT or Apache-2.0, `svelte`
- **SystemVerilog** — `tree-sitter-systemverilog` 0.5.0, MIT, `sv, svh` (`sv` and `svh` already belong to Verilog)
- **VHDL** — `tree-sitter-vhdl` 1.4.0, MIT, `vhd, vhdl`
- **Vue** — `tree-sitter-vue-next` 0.1.0, MIT, `vue`
- **Zsh** — `tree-sitter-zsh` 0.64.3, MIT, `zsh`

### Check the link to tree-sitter 0.25 first (10)

These do not declare `tree-sitter-language` in their manifest. Some still expose
`LANGUAGE` and only pin an old tree-sitter for their own tests; others really pin 0.20
to 0.22, and then no amount of Cargo patching will make the types meet — that is a
fork, or a wait.

- **BitBake** — `tree-sitter-bitbake` 1.1.0, MIT, `bb, bbappend`
- **Cap'n Proto** — `tree-sitter-capnp` 1.5.0, MIT, `capnp`
- **COBOL** — `tree-sitter-cobol` 0.1.0, MIT, `cob, cbl`
- **DOT** — `tree-sitter-dot` 0.1.6, MIT, `dot, gv`
- **Fish** — `tree-sitter-fish` 3.6.0, MIT, `fish`
- **Hare** — `tree-sitter-hare` 0.20.7, MIT, `ha`
- **Pug** — `tree-sitter-pug` 0.0.1, MIT, `pug, jade`
- **Smithy** — `tree-sitter-smithy` 0.0.1, MIT, `smithy`
- **Thrift** — `tree-sitter-thrift` 0.5.0, MIT, `thrift`
- **Vim script** — `tree-sitter-vim` 0.4.0, MIT, `vim`

### Data and configuration: parsed, nothing to index (8)

No declarations, so no symbols and no lineage. Registering one only buys a cache entry
and a parse that fails on a malformed file; only the link matters.

- **CSV** — `tree-sitter-csv` 1.2.0, MIT, `csv`
- **Diff** — `tree-sitter-diff` 0.1.0, MIT, `diff, patch`
- **INI** — `tree-sitter-ini` 1.4.0, Apache-2.0, `ini`
- **JSON5** — `tree-sitter-json5-orchard` 0.1.1, MIT, `json5`
- **Markdown** — `tree-sitter-md` 0.5.4, MIT, `md, markdown`
- **TOML** — `tree-sitter-toml-ng` 0.7.0, MIT, `toml`
- **XML** — `tree-sitter-xml` 0.7.0, MIT, `xml`
- **YAML** — `tree-sitter-yaml` 0.8.0, MIT, `yaml, yml`

### No crate at all (3)

The homepage lists these as bindings, and nobody has published a grammar under any name,
fork or repackaging. One of them is a dialect a grammar in this list already reads; the
others would need a grammar written, not a dependency added.

- **Guile** — nothing published; it would read `scm` (the Scheme grammar reads it: `tree-sitter-scheme` is in this list)
- **Janet** — nothing published; it would read `janet`
- **Pharo / Smalltalk** — nothing published; it would read `st`
<!-- register:end -->

## Deliberately absent

- **A grammar loaded at run time.** 32 tree-sitter grammars are compiled in, and this
  page exists because a plugin system would need a C ABI boundary, a signature over a
  shared object, and a decision about `unsafe` that the workspace denies. Revisit when
  a real repository asks for a language twice.
- **A shell-out to `tree-sitter build`.** It would need the tree-sitter CLI on the
  user's machine and a compiler at commit time, and it produces the same shared
  object a plugin system needs.
