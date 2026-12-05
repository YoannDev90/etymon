<!-- etymon-source: index.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

etymon is a version control system that stores history as content-addressed
objects, records durable state in a replicated operation log, and builds a
semantic index over the code it stores. It is designed for repositories that are
large enough that "check out everything and grep" stops being a strategy, and for
workflows where several agents commit at the same time.

The two binaries are:

| Binary | Purpose |
| --- | --- |
| `etymon` | The command-line client. Everything a person or an agent runs. |
| `etyemond` | The local daemon. It owns the repository lock, watches the working tree, and serves concurrent writers. |

## What makes it different

- **Objects are canonical.** One logical value has exactly one byte
  representation. A decoder rejects anything else.
- **The log is the durable truth.** Refs are a projection of the operation log,
  not a separate mutable database.
- **A workspace is a value.** A workspace is a directory, a base commit and an
  overlay. Several workspaces can share one repository without copying it.
- **The index understands code.** Files, modules, symbols, imports and calls are
  extracted per blob and queried at the revision you ask for.
- **Git is a bridge, not the format.** `etymon git import` and `etymon git
  export` move history in and out without making Git the on-disk model.

## A five-minute tour

```sh
# Create a repository
mkdir demo && cd demo
etymon init

# Write a file and commit it
printf 'pub fn greet() {}\n' > lib.rs
etymon status
etymon commit -m "Add greet"

# Look at the history
etymon log --limit 5

# Ask what the code contains
etymon symbols lib.rs
etymon map HEAD --json

# Render a searchable map
etymon map HEAD --html map.html
xdg-open map.html
```

## Where to go next

- New to the tool: [Install](Install) and
  [Your first repository](Your-first-repository).
- Want the model: [Objects and identity](Objects-and-identity) and
  [The operation log](The-operation-log).
- Want to navigate a large codebase: [Read the code map](Read-the-code-map)
  and [Search and navigate the map](Search-and-navigate-the-map).
- Coming from Git: [Import and export Git](Import-and-export-Git).
- Contributing: [Build and test](Build-and-test).

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
