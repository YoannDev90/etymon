<!-- etymon-source: guides/git.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`etymon-git` is a migration bridge, not a wire-protocol implementation. It reads
a local Git object store and writes the same history into Etymon, and it writes
Etymon history back into a new or empty Git worktree or bare repository.

## Import

`etymon git import` does not clone a URL. Clone with Git first, then import the
local repository into an empty Etymon repository.

```sh
# 1. Clone the Git source
git clone https://github.com/YoannDev90/etymon source

# 2. Create a separate Etymon repository
mkdir target
cd target
etymon init

# 3. Import the local Git repository
etymon git import ../source
```

The first import requires an empty Etymon repository. Later imports update the
refs that moved, add objects that are new, and delete refs the sidecar records
but the source no longer has.

```console
$ etymon git import ../source
import 1276 blobs, 1147 trees, 141 commits, 3 tags, 6 refs
```

The human report is one line, followed by `skipped ...` lines for anything the
bridge refused. `--json` returns the same counts in the versioned envelope.

## What is preserved

- loose and packed objects: blob, tree, commit and annotated tag;
- pack index v1 and v2, PACK v2 and v3, `OFS_DELTA` and `REF_DELTA` chains;
- SHA-1 and SHA-256 identifiers, selected from the repository config;
- file, executable, symlink, subtree and gitlink modes;
- refs under `refs/`, `packed-refs`, and symbolic refs;
- `HEAD`, symbolic or detached;
- unknown commit and tag headers, preserved as Etymon `extra` fields;
- alternate object stores: `objects/info/alternates` is followed recursively,
  for loose objects and packs;
- LFS pointers, expanded from the local `.git/lfs/objects` cache with `--lfs`;
  `--strict` fails the import instead of keeping a pointer it cannot expand;
- checked-out submodules as child Etymon repositories; `.gitmodules` stays
  ordinary content;
- a fidelity report naming every ref or object the bridge refused.

Export writes loose objects by default, or a PACK v2 file and its index under
`--pack`; the pack is written and renamed before any ref names it.

A gitlink stays in the parent tree: the raw Git identifier is stored at the start
of the Etymon tree entry's identifier, with the rest zero. Export reads it back
with the repository's width.

A checked-out submodule is imported into a child Etymon repository under
`.etymon/submodules/<sha256(path)>`, recursively. `--fetch-submodules` delegates
a remote fetch, credentials and LFS smudge to
`git submodule update --init --recursive`; a path that escapes the repository
and a remote cycle are refused. Export writes each child repository into
`.git/modules/<path>` with a `.git` file, so a later `git submodule` command can
read it; a bare export reports submodules as skipped.

## What is refused

- fetching a submodule that is not checked out without `--fetch-submodules`;
- grafts and replace semantics;
- fetching LFS objects from a remote LFS server: only the local cache is read;
- an unsupported mode or ref, which is listed in the report and skipped;
- a ref whose object cannot be resolved from a loose object, a local pack or an
  alternate.

Objects written before a later failure stay in the store as unreachable objects.
`etymon fsck` lists them and `etymon gc` can remove them. `fsck --recursive` and
`gc --recursive` traverse child repositories, and `etymon backup` includes their
durable state.

## Incremental import

An import is resumable without a journal. Every object is content-addressed and
written atomically, so rerunning an interrupted walk skips what is present and
continues with what is missing. A ref update is applied only after all its
objects are written, so a crash leaves a valid prefix, not a half ref.

An unchanged repository appends nothing. A second import checks that, and a
changed or deleted ref checks the incremental path:

```sh
etymon git import ../source
etymon git import ../source   # no new log entry
```

The object format is read from `objectformat` under `[extensions]` in the Git
config, defaulting to SHA-1. Import records it in `.etymon/git`:

```text
etymon-git: 1
hash: sha1
```

Export reads the sidecar and writes the matching Git config. An unknown format is
refused, and an identifier whose length disagrees with the configured format is
malformed, not guessed.

## Export

```sh
mkdir ../exported
etymon git export ../exported
cd ../exported
git fsck --full
git log --oneline -5
```

The target may be absent, an empty Git worktree (`git init` with no objects,
refs or reflogs), or an empty bare repository. A target that already has objects
or refs is refused rather than mixed with the exported history.

Export rebuilds each Git object from its Etymon peer rather than reading a side
table. Blobs are byte-identical, trees use Git's directory-suffix ordering and
mode spelling, and commits and tags recreate the Git header lines. Unknown
headers are written in the same order they were imported, after the standard
headers. This is exact for Git's canonical commit and tag header order.

A hand-written object that interleaves a non-standard header before `author` or
`committer` is normalized; its object identifier can change, so the bridge does
not claim exactness for that object.

Internal `refs/etymon/*` collection refs are not exported.

## Round-trip check

The exit criterion is:

```text
export(import(repo)) reproduces every reachable object id of the source repository
```

A practical check on your own repository:

```sh
etymon git import ../source
etymon git export ../roundtrip
git -C ../source rev-list --objects --all | sort > /tmp/source.txt
git -C ../roundtrip rev-list --objects --all | sort > /tmp/roundtrip.txt
diff -u /tmp/source.txt /tmp/roundtrip.txt
```

The object identifiers should match. The Etymon identifiers will not: Etymon uses
BLAKE3 and its own canonical encoding. The bridge preserves the Git identifiers
inside the tree entries and commit headers where they are needed for export.

## JSON

```sh
etymon git import ../source --json
etymon git export ../roundtrip --json
```

The report has `blobs`, `trees`, `commits`, `tags`, `refs`, `skipped` and
`clean`. `clean` is true when nothing was skipped.

## Common mistakes

- Passing a URL to `etymon git import`. Clone first; the argument is a path.
- Running the command outside an Etymon repository. It discovers `.etymon/repo`
  from the current directory.
- Cloning into a directory that already contains a file named `etymon`. Choose
  an explicit destination: `git clone URL source`.
- Exporting into a non-empty Git repository. The bridge refuses to mix histories.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
