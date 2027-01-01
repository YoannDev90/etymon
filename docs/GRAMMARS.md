# Grammars that are not compiled in

`docs/LANGUAGES.md` records the audit of what is compiled in: 31 tree-sitter
grammars, plus the hand-written Rust reader. This page is the other half — the register of what a repository might hold and Etymon cannot
read today, with what it would take to add it, so that a session does not have to
re-derive any of it from crates.io.

Checked 2026-12-31 against <https://crates.io>. Versions move; the date is here so a
stale row is visible rather than plausible. The register is checked by a test
(`crates/etymon-semantic/tests/register.rs`): a crate named here must not be in
`crates/etymon-semantic/Cargo.toml`, so adding a grammar forces the row out of this
table and into `docs/LANGUAGES.md`.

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
   `cargo fmt --all`, `cargo deny check`. Then move the row out of this page.

## Three obstacles, which is what the columns are for

**`tags.scm`.** The generic extractor reads declarations from the grammar's
`queries/tags.scm`. A grammar without one is not unusable: `Language` takes wrappers
and fallbacks, and the walk still finds calls and imports inside whatever it is told
is a declaration. It is code to write rather than a dependency to add, which is why
the column matters before starting.

**Linking to tree-sitter 0.25.** A grammar that depends on `tree-sitter-language`
exposes `LANGUAGE: LanguageFn`, which this crate's 0.25 accepts and converts. A
grammar that pins its own `tree-sitter` (0.20 to 0.22) cannot be linked at all: its
`Language` is a value of a *different* crate version, and Cargo will build both.
"Links 0.25 = no" therefore means "check the crate's Cargo.toml, or fork it" — some
of those crates expose `LANGUAGE` anyway and only declare the old tree-sitter for
their tests. Verify before ruling one out.

**Licence.** `deny.toml` allows MIT, Apache-2.0 (and its LLVM exception), BSD-2 and 3
Clause, CDLA-Permissive-2.0, ISC, MPL-2.0, Unicode-3.0, Unlicense and Zlib.
`cargo deny check` fails the build on anything else, so `tree-sitter-wgsl` (CC0-1.0)
needs a decision recorded in `deny.toml` before it needs a line of code.

A fourth thing is not a column because it is rare: a language named by *file name*
rather than by extension — `Dockerfile`, `Makefile`, `CMakeLists.txt`, `BUILD`,
`WORKSPACE`. `for_path` matches extensions today, so those need a name rule there
first. The Note column says which rows those are.

## The register

| Language | Crate | Extensions | Version | Licence | `tags.scm` | Links 0.25 | Note |
|---|---|---|---|---|---|---|---|
| Ada | `tree-sitter-ada` | `adb, ads` | 0.9.2 | MIT | no | yes | no `tags.scm` yet: the declarations would be hand-written |
| Clojure | `tree-sitter-clojure` | `clj, cljs, cljc` | 0.1.0 | MIT | no | yes |  |
| Common Lisp | `tree-sitter-commonlisp` | `lisp, lsp, cl` | 0.4.1 | MIT | yes | yes |  |
| Crystal | `tree-sitter-crystal` | `cr` | 0.1.0 | MIT | no | yes | 0.1.0, and a young grammar |
| D | `tree-sitter-d` | `d` | 0.8.2 | MIT | yes | yes |  |
| Delphi / Pascal | `tree-sitter-pascal` | `pas, dpr, pp` | 0.10.2 | MIT | no | yes | no `tags.scm` yet |
| Emacs Lisp | `tree-sitter-elisp` | `el` | 1.7.2 | MIT | yes | yes |  |
| Nim | `tree-sitter-nim` | `nim` | 0.1.0 | MIT | no | yes | 0.1.0 |
| Odin | `tree-sitter-odin` | `odin` | 2.0.0 | MIT | no | yes | no `tags.scm` yet |
| Perl | `tree-sitter-perl` | `pl, pm` | 1.1.2 | MIT | no | yes | no `tags.scm` yet; `pl` meets Prolog below |
| R | `tree-sitter-r` | `r, R` | 1.3.0 | MIT | yes | yes |  |
| Racket | `tree-sitter-racket` | `rkt, rktl` | 0.25.0 | MIT | yes | yes |  |
| Scheme | `tree-sitter-scheme` | `scm, ss` | 0.25.0 | MIT | no | yes | no `tags.scm` yet |
| Guile | — | `scm` | — | — | — | — | no crate on crates.io at the check; `tree-sitter-scheme` reads the syntax |
| Janet | — | `janet` | — | — | — | — | no crate on crates.io at the check |
| Pharo / Smalltalk | — | `st` | — | — | — | — | no crate on crates.io at the check |
| Apex | `tree-sitter-apex` | `cls, trigger` | 1.0.0 | MIT | no | no | pins its own tree-sitter: check before linking |
| Bicep | `tree-sitter-bicep` | `bicep` | 1.1.0 | MIT | no | yes | no `tags.scm` yet |
| COBOL | `tree-sitter-cobol` | `cob, cbl` | 0.1.0 | MIT | no | no | no `tags.scm`; pins its own tree-sitter |
| CUDA | `tree-sitter-cuda` | `cu, cuh` | 0.21.2 | MIT | no | yes |  |
| Elm | `tree-sitter-elm` | `elm` | 5.9.4 | MIT | yes | yes |  |
| Erlang | `tree-sitter-erlang` | `erl, hrl` | 0.23.0 | MIT | no | yes |  |
| Fortran | `tree-sitter-fortran` | `f, f90, f95, f03, for` | 0.6.0 | MIT | yes | yes |  |
| F# | `tree-sitter-fsharp` | `fs, fsi, fsx` | 0.3.13 | MIT | yes | yes |  |
| Gleam | `tree-sitter-gleam` | `gleam` | 1.0.0 | Apache-2.0 | yes | yes | Apache-2.0 |
| GLSL | `tree-sitter-glsl` | `glsl, vert, frag, geom, comp` | 0.2.0 | MIT | no | yes | no `tags.scm` yet |
| Groovy | `tree-sitter-groovy` | `groovy, gradle` | 0.1.2 | MIT | no | yes | no `tags.scm` yet |
| Hare | `tree-sitter-hare` | `ha` | 0.20.7 | MIT | no | no | pins its own tree-sitter: check before linking |
| HLSL | `tree-sitter-hlsl` | `hlsl, fx, fxh` | 0.2.0 | MIT | no | yes | no `tags.scm` yet |
| MATLAB | `tree-sitter-matlab` | `m` | 1.3.6 | MIT | no | yes | `m` also names an Objective-C file: one extension, two languages |
| Nickel | `tree-sitter-nickel` | `ncl` | 0.6.0 | MIT | no | yes | no `tags.scm` yet |
| Objective-C | `tree-sitter-objc` | `m, mm` | 3.0.2 | MIT | no | yes | no `tags.scm` yet |
| Prolog | `tree-sitter-prolog` | `pl, pro` | 0.1.0 | MIT | no | yes | `pl` meets Perl above |
| Solidity | `tree-sitter-solidity` | `sol` | 1.2.13 | MIT | yes | yes |  |
| SQL | `tree-sitter-sql-bigquery` | `sql` | 0.8.0 | MIT | no | no | no dialect-neutral grammar on crates.io at the check; this one is BigQuery, and pins its own tree-sitter |
| SystemVerilog | `tree-sitter-systemverilog` | `sv, svh` | 0.5.0 | MIT | no | yes | `sv` and `svh` are already Verilog's |
| VB.NET | `tree-sitter-vbnet` | `vb` | 1.1.1 | MIT | yes | yes |  |
| VHDL | `tree-sitter-vhdl` | `vhd, vhdl` | 1.4.0 | MIT | no | yes |  |
| WGSL | `tree-sitter-wgsl` | `wgsl` | 0.0.6 | CC0-1.0 | no | no | CC0-1.0 is not in `deny.toml`: a licence decision comes first |
| Angular templates | `tree-sitter-angular` | `html` | 0.9.2 | MIT | no | no | parses HTML, which is already registered as parsed |
| Astro | `tree-sitter-astro` | `astro` | — | — | — | — | no crate on crates.io at the check |
| Batch | `tree-sitter-batch` | `bat, cmd` | 0.11.1 | MIT | no | yes |  |
| BitBake | `tree-sitter-bitbake` | `bb, bbappend` | 1.1.0 | MIT | no | no | pins its own tree-sitter: check before linking |
| CMake | `tree-sitter-cmake` | `cmake, CMakeLists.txt` | 0.7.7 | MIT | no | yes | `CMakeLists.txt` has no extension: `for_path` needs a name rule |
| Devicetree | `tree-sitter-devicetree` | `dts, dtsi` | 0.15.0 | MIT | no | yes | no `tags.scm` yet |
| Dockerfile | `tree-sitter-dockerfile` | `Dockerfile` | 0.2.0 | MIT | no | no | `Dockerfile` has no extension: `for_path` needs a name rule |
| DOT | `tree-sitter-dot` | `dot, gv` | 0.1.6 | MIT | no | no | pins its own tree-sitter: check before linking |
| Fish | `tree-sitter-fish` | `fish` | 3.6.0 | MIT | no | no | pins its own tree-sitter: check before linking |
| Handlebars | `tree-sitter-handlebars` | `hbs, handlebars` | 0.1.0 | MIT | no | yes | no `tags.scm` yet |
| Jinja | `tree-sitter-jinja` | `jinja, j2` | 0.13.1 | Apache-2.0 | no | no | pins its own tree-sitter: check before linking |
| Make | `tree-sitter-make` | `mk, Makefile` | 1.1.1 | MIT | no | yes | `Makefile` has no extension: `for_path` needs a name rule |
| Markdown | `tree-sitter-md` | `md, markdown` | 0.5.4 | MIT | no | yes | parsed, no symbols |
| PowerShell | `tree-sitter-powershell` | `ps1, psm1` | 0.26.6 | MIT | no | yes | no `tags.scm` yet |
| Pug | `tree-sitter-pug` | `pug, jade` | 0.0.1 | MIT | no | no | 0.0.1; pins its own tree-sitter |
| Svelte | `tree-sitter-svelte` | `svelte` | 0.10.2 | MIT | yes | no | no `tags.scm`; pins its own tree-sitter |
| Vim script | `tree-sitter-vim` | `vim` | 0.4.0 | MIT | no | no | pins its own tree-sitter: check before linking |
| Vue | `tree-sitter-vue` | `vue` | 0.0.3 | MIT | no | no | 0.0.3; pins its own tree-sitter |
| Zsh | `tree-sitter-zsh` | `zsh` | 0.64.3 | MIT | no | yes | no `tags.scm` yet |
| Cap'n Proto | `tree-sitter-capnp` | `capnp` | 1.5.0 | MIT | no | no | pins its own tree-sitter: check before linking |
| CSV | `tree-sitter-csv` | `csv` | 1.2.0 | MIT | no | no | parsed, no symbols |
| Diff | `tree-sitter-diff` | `diff, patch` | 0.1.0 | MIT | no | yes | parsed, no symbols |
| GraphQL | `tree-sitter-graphql` | `graphql, gql` | 0.3.1 | MIT | no | yes | no `tags.scm` yet |
| HCL / Terraform | `tree-sitter-hcl` | `tf, tfvars, hcl` | 2.0.0 | Apache-2.0 | no | yes | Apache-2.0; no `tags.scm` yet |
| INI | `tree-sitter-ini` | `ini` | 1.4.0 | Apache-2.0 | no | yes | Apache-2.0; parsed, no symbols |
| JSON5 | `tree-sitter-json5` | `json5` | 0.1.0 | MIT | no | no | parsed, no symbols |
| Jsonnet | `tree-sitter-jsonnet` | `jsonnet, libsonnet` | 0.1.1 | MIT | yes | yes |  |
| Nix | `tree-sitter-nix` | `nix` | 0.3.0 | MIT | yes | yes |  |
| Protobuf | `tree-sitter-proto` | `proto` | 0.6.1 | MIT | yes | yes |  |
| Smithy | `tree-sitter-smithy` | `smithy` | 0.0.1 | MIT | yes | no | 0.0.1; no `tree-sitter-language` link |
| Starlark | `tree-sitter-starlark` | `bzl, BUILD, WORKSPACE` | 1.3.0 | MIT | no | yes | `BUILD` and `WORKSPACE` have no extension: `for_path` needs a name rule |
| Thrift | `tree-sitter-thrift` | `thrift` | 0.5.0 | MIT | no | no | pins its own tree-sitter: check before linking |
| TOML | `tree-sitter-toml-ng` | `toml` | 0.7.0 | MIT | no | yes | parsed, no symbols; `tree-sitter-toml` 0.20 is the older crate and pins tree-sitter |
| XML | `tree-sitter-xml` | `xml` | 0.7.0 | MIT | no | yes | parsed, no symbols |
| YAML | `tree-sitter-yaml` | `yaml, yml` | 0.8.0 | MIT | no | yes | parsed, no symbols |


Counted at the check: 74 languages, four of them with no crate at all (Astro, Guile,
Janet and Pharo). Of the 70 with a crate:

- **14 can be added today** with a dependency, a `Language` value and a row in
  `docs/LANGUAGES.md`, because they ship `queries/tags.scm` and link against
  `tree-sitter-language`: Common Lisp, D, Emacs Lisp, R, Racket, Elm, Fortran, F#,
  Gleam, Solidity, VB.NET, Jsonnet, Nix and Protobuf.
- **16 ship `tags.scm`** in total; the other 54 would need their declarations written
  by hand as wrappers or fallbacks. That is the difference between an hour and a day.
- **20 do not declare `tree-sitter-language`**, so they must be checked against
  tree-sitter 0.25 — and forked if they really pin an older tree-sitter. The Note
  column marks them.
- **66 are permissively licensed**; `tree-sitter-wgsl` is CC0-1.0 and would fail
  `cargo deny`, so its licence comes before its code.

Two extensions are claimed twice in this list — `m` (MATLAB and Objective-C) and `pl`
(Perl and Prolog) — and two are already taken by a compiled-in grammar: `sv` and
`svh` belong to Verilog. `for_path` picks one language per extension, so any of those
needs a decision, not a merge.

### Deliberately absent

- **A grammar loaded at run time.** 31 tree-sitter grammars are compiled in, and this
  page exists because
  a plugin system would need a C ABI boundary, a signature over a shared object, and
  a decision about `unsafe` that the workspace denies. Revisit when a real repository
  asks for a language twice.
- **A shell-out to `tree-sitter build`.** It would need the tree-sitter CLI on the
  user's machine and a compiler at commit time, and it produces the same shared
  object a plugin system needs.
