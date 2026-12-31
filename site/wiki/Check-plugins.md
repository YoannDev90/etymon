<!-- etymon-source: guides/plugins.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

A plugin is a WebAssembly module the repository opts into by path. It is handed
files and answers with problems, which `etymon plugin check` prints like a
compiler would. A plugin is how a rule that only your repository has gets
enforced without patching `etymon`.

## Install one

Copy a module into `.etymon/plugins/`:

```sh
mkdir -p .etymon/plugins
cp examples/plugins/no-unwrap.wat .etymon/plugins/no-unwrap.wasm
etymon plugin list
```

The text form is accepted as well as the binary one, so a plugin can be a file a
reviewer reads before running it.

```sh
etymon plugin check
etymon plugin check src/
etymon plugin check --json
etymon plugin check --plugin path/to/other.wasm
```

A problem prints as `path:line: severity code: message (plugin)`, and the command
exits non-zero when a plugin reported an `error`. Plugins are local metadata:
they are never cloned, exported, backed up or packed, so a repository that
arrives from a remote brings no code with it.

## What a plugin can see

The host instantiates the module with an empty import set. A guest has no clock,
no randomness, no filesystem and no network, so the same files always give the
same answer. Fuel bounds one call (200 million instructions), memory is capped
at 64 MiB, and one request or answer may not pass 8 MiB. Requests are batched, so
a large repository is checked in several calls rather than refused.

`ETYMON_PLUGIN_FUEL`, `ETYMON_PLUGIN_MEMORY` and `ETYMON_PLUGIN_BYTES` change the
limits; an invalid value fails the run.

## Write one

Four exports and two JSON documents:

```wat
(memory (export "memory") 1)
(func (export "etymon_alloc") (param i32) (result i32))   ;; reserve bytes
(func (export "etymon_manifest") (result i64))            ;; (ptr << 32) | len
(func (export "etymon_run") (param i32 i32) (result i64)) ;; (ptr << 32) | len
```

`etymon_manifest` answers
`{"abi":1,"name":"no-unwrap","kind":"check"}`, and `etymon_run` receives
`{"abi":1,"kind":"check","files":[{"path":"src/lib.rs","text":"..."}]}` and
answers `{"problems":[{"path":"src/lib.rs","line":3,"severity":"error","code":"no-unwrap","message":"do not call unwrap()"}]}`.

A problem that names a file the host did not send is refused: a report never
mentions a file the walk did not read. A guest that imports anything, traps,
runs out of fuel or answers something that is not the result schema fails the
command with its own name in the error.

The shipped `examples/plugins/no-unwrap.wat` is a complete checker in about a
hundred lines of text format, and it is what the tests run.

## When not to write one

If the rule is about the shape of the code, `etymon semantic-diff`, `dead-code`,
`risk` and `api-diff` already answer it from the extract the repository keeps. A
plugin earns its place when the rule needs knowledge those commands do not have:
a licence header, a file-naming convention, a string that must not appear.

Plugins are code you installed, and the sandbox is about capability, not
honesty: a plugin can report a problem that is not there or miss one that is. To
make a check block a commit, call it from a `pre-commit` hook.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
