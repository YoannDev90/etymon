# Languages

The tree-sitter homepage has two lists: language bindings, which are host
libraries for embedding tree-sitter, and parsers, which are grammars for source
files. Etymon extracts source, so the parser list is the relevant one. This page
records the audit against <https://tree-sitter.github.io/tree-sitter/>, checked
2026-11-26.

## Parsers listed by tree-sitter

Every entry in the homepage parser list is registered in
`etymon_semantic::tree::LANGUAGES`. Code languages extract declarations and
same-file calls; CSS, ERB/EJS, HTML, JSDoc, JSON and Regex are parsed and cached
but produce no symbols, because they have no declarations in the sense the map
uses.

| Homepage entry | Etymon name | Extensions | Extraction |
| --- | --- | --- | --- |
| Agda | `agda` | `agda` | modules, data, records, functions |
| Bash | `bash` | `sh`, `bash` | functions |
| C | `c` | `c`, `h` | functions |
| C++ | `cpp` | `cc`, `cpp`, `cxx`, `hh`, `hpp`, `hxx` | namespaces, classes, functions, methods |
| C# | `csharp` | `cs` | namespaces, classes, methods |
| CSS | `css` | `css` | parsed, no symbols |
| ERB / EJS | `erb` | `erb`, `ejs` | parsed, no symbols |
| Go | `go` | `go` | functions, methods, package-qualified calls |
| Haskell | `haskell` | `hs`, `lhs` | functions, data, classes |
| HTML | `html` | `html`, `htm` | parsed, no symbols |
| Java | `java` | `java` | classes, methods, class-qualified calls |
| JavaScript | `javascript` | `js`, `jsx`, `mjs`, `cjs` | classes, functions, methods |
| JSDoc | `jsdoc` | `jsdoc` | parsed, no symbols |
| JSON | `json` | `json` | parsed, no symbols |
| Julia | `julia` | `jl` | modules, structs, functions, calls |
| OCaml | `ocaml`, `ocaml-interface` | `ml`, `mli` | modules, types, functions, calls |
| PHP | `php` | `php` | classes, functions, methods |
| Python | `python` | `py`, `pyi` | classes, functions, methods, module-qualified calls |
| Regex | `regex` | `regex` | parsed, no symbols |
| Ruby | `ruby` | `rb` | classes, methods, calls |
| Rust | `rust` | `rs` | modules, types, impls, functions, methods |
| Scala | `scala` | `scala`, `sc` | classes, traits, objects, functions |
| TypeScript | `typescript`, `tsx` | `ts`, `mts`, `cts`, `tsx` | classes, interfaces, functions, methods |
| Verilog | `verilog` | `v`, `vh`, `sv`, `svh` | modules, functions, tasks, classes |
| WGSL | `wgsl` | `wgsl` | structs, functions, type aliases, calls |

Etymon also registers Dart, Elixir, Kotlin, Lua, Swift, WGSL and Zig, which are not
in the homepage parser list but have upstream grammars. They are code languages and
extract declarations like the rest. WGSL comes from `tree-sitter-wgsl-bevy`, the
grammar Bevy maintains: `tree-sitter-wgsl` itself is CC0-1.0 and pins tree-sitter
0.20, so it cannot be linked; its tags query is written here, in
`etymon_semantic::tree::WGSL_TAGS`.

## Languages that appear only as bindings

The homepage also lists bindings. A binding is a library for one host language,
not a grammar for one source language. C#, Go, Haskell, Java, JavaScript,
Kotlin, Python, Rust, Swift, Zig, C++, Julia, Lua, OCaml, PHP and Ruby appear in
both lists and are supported through their grammars.

These appear only as bindings, so there is no parser to register from the
homepage list: Crystal, D, Delphi, ELisp, Guile, Janet, Odin, Perl, Pharo and R.
Adding one would mean choosing and maintaining a separate grammar; it is not part
of the parser-list audit.

`docs/GRAMMARS.md` is the register for exactly that case: every language that is
not compiled in, with the crate that would bring it, the version and licence seen at
the last check, whether the crate ships `queries/tags.scm`, whether it can link
against tree-sitter 0.25, and the six steps that add one. Read it before starting a
grammar; it exists so that the answer is not re-derived from crates.io each time.

Python, Go and Java calls written through an imported module, package or class are
resolved by the repository pass; a receiver whose type is not stated is dropped.
Go files share their directory's package module, and Java files share their
package module after `src/main/java`, `src/test/java` (and the Kotlin, Scala and
Groovy equivalents) is dropped.

## Tests

`crates/etymon-semantic/tests/multilang.rs` has a smoke test per code language,
a test that every registered grammar has an extension, and a test that the six
parse-only grammars accept a file and return no symbols. The test names are the
contract: a grammar that stops extracting a declaration fails there.
