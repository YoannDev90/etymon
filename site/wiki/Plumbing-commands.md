<!-- etymon-source: reference/plumbing.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

The plumbing commands are the small, explicit layer under `commit` and `status`.
They are useful for scripts, for understanding the format, and for building a
commit by hand when you want to see every step.

## Hash a blob

```sh
etymon hash-object README.md
etymon hash-object --stdin < README.md
etymon hash-object README.md --write
```

Without `--write`, the command prints the identifier and stores nothing. With
`--write`, the blob is written to the object store.

```console
$ printf 'hello\n' | etymon hash-object --stdin
8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4
```

The identifier is `BLAKE3(type || varint(length) || payload)`. It is not a SHA-1
or SHA-256 Git identifier.

## Inspect an object

```sh
etymon cat-file <oid>
etymon cat-file <oid> --type
etymon cat-file <oid> --size
etymon cat-file <oid> --pretty
```

| Mode | Output |
| --- | --- |
| none | the payload |
| `--type` | `blob`, `tree`, `commit` or `tag` |
| `--size` | payload length |
| `--pretty` | a readable form for commits and tags |

`cat-file` verifies the object against its identifier before printing it. A
corrupt object is an error, not a best-effort decode.

## Fold a directory into a tree

```sh
etymon write-tree
etymon write-tree src
```

The command walks the directory, writes a blob for every file, builds subtrees
bottom-up, and prints the root tree identifier. It respects file modes and
symlinks. A nested workspace marker is skipped, so a workspace inside a
repository does not leak into its parent's tree.

```console
$ etymon write-tree
4f2a...
```

## Create a commit

```sh
etymon commit-tree <tree> -m "Message"
etymon commit-tree <tree> -p <parent> -m "Message"
etymon commit-tree <tree> -p <parent-a> -p <parent-b> -m "Merge"
```

`-p/--parent` may repeat, in order. The command writes a commit object and
prints its identifier. It does not move a ref; use `etymon branch` or a normal
`commit` for that.

```sh
tree=$(etymon write-tree)
commit=$(etymon commit-tree "$tree" -m "Hand-built commit")
etymon branch hand-built "$commit"
```

## A full hand-built flow

```sh
# 1. Write a blob
blob=$(printf 'hello\n' | etymon hash-object --stdin --write)

# 2. Build a tree by hand is not exposed as a command; use write-tree.
mkdir -p /tmp/hand
printf 'hello\n' > /tmp/hand/hello.txt
tree=$(etymon write-tree /tmp/hand)

# 3. Create the commit
commit=$(etymon commit-tree "$tree" -m "Add hello")

# 4. Point a branch at it
etymon branch hand "$commit"

# 5. Inspect
etymon log hand --limit 1
etymon cat-file "$commit" --pretty
```

## Why plumbing exists

The high-level commands are convenient, but they hide the object model. The
plumbing layer makes the model visible:

- a blob is content, addressed by BLAKE3;
- a tree is a sorted list of names, modes and identifiers;
- a commit is a tree, parents, identities and a message;
- a ref is a name for a commit.

When a high-level command behaves unexpectedly, `write-tree`, `commit-tree` and
`cat-file` let you reproduce the same state one object at a time.

## JSON

The plumbing commands do not implement `--json`. Each prints one identifier or
one payload on stdout, so a script reads that single line:

```sh
tree=$(etymon write-tree)
commit=$(etymon commit-tree "$tree" -m "Hand-built commit")
```

See [JSON output](JSON-output) for the commands that do return an
envelope.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
