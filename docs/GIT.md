# Git bridge

`etymon-git` imports and exports Git repositories at the object level. The bridge
is a migration path, not a wire-protocol implementation: it reads the Git object
store and writes it back, so a user can try Etymon and still return to Git.

## First slice

The first slice is deliberately small and has a verifiable exit criterion:

```text
export(import(repo)) reproduces every reachable object id of the source repository
```

It covers:

- loose and packed objects: blob, tree, commit and annotated tag;
- pack index v1 and v2, PACK v2 and v3, and `OFS_DELTA`/`REF_DELTA` chains;
- SHA-1 object identifiers;
- file, executable, symlink, subtree and gitlink modes;
- refs under `refs/`, plus `packed-refs` and symbolic refs (resolved to their
  target object; only `HEAD` keeps its symbolic form);
- `HEAD`, symbolic or detached;
- unknown commit and tag headers, preserved as Etymon `extra` fields;
- a fidelity report that names every ref or object the bridge refused.

It does not cover:

- SHA-256 repositories;
- alternate object stores: a base that only exists in `objects/info/alternates`
  is missing, not silently fetched;
- incremental or resumable import;
- LFS pointer expansion, submodule fetching, grafts and replace semantics;
- export to a packfile.

Those are refused or reported, never guessed. A ref whose object cannot be
resolved from a loose object or a local pack is listed in the report; the command
exits with an error when no ref could be imported.

## Import

```sh
etymon git import /path/to/git-worktree
```

The target Etymon repository must be empty. The bridge walks every ref, imports
the reachable objects into the Etymon object store, then appends one log entry
containing the `ref.updated` operations. `HEAD` is written after the entry.

Objects come from loose files first. When a loose file is absent, the bridge
reads `objects/pack/*.idx`, finds the offset, inflates the PACK entry and follows
`OFS_DELTA` and `REF_DELTA` bases. Deltas may chain and may cross packs; a base
may also be loose. The reconstructed object is hashed and must match the id the
index and the tree or commit named. The index checksum and the pack trailer are
checked when the index is loaded.

Gitlinks are preserved without fetching the submodule: the Git SHA-1 is stored in
the first 20 bytes of the Etymon tree entry's identifier, with the rest zero.
Export reads it back exactly. A gitlink created by Etymon itself has no raw Git
SHA-1, so exporting it is refused rather than invented.

An unsupported mode or ref is listed in the report and skipped. Objects already
written before a later failure stay in the store as unreachable objects; `fsck`
lists them and `gc` can remove them.

## Export

```sh
etymon git export /path/to/new-worktree
```

The target may be absent, an empty Git worktree (`git init` with no objects,
refs or reflogs), or an empty bare repository. Export writes loose Git objects,
`refs/heads/*`, `refs/tags/*`, `HEAD` and a minimal `config`. Git can then pack
the repository itself. A target that already has objects or refs is refused
rather than mixed with the exported history.

Export rebuilds each Git object from its Etymon peer rather than reading a side
table. Blobs are byte-identical, trees use Git's directory-suffix ordering and
mode spelling, and commits/tags recreate the Git header lines. Unknown headers
are written in the same order they were imported, after the standard headers.
This is exact for Git's canonical commit and tag header order. A hand-written
object that interleaves a non-standard header before `author` or `committer` is
normalised; its object id can change, so the bridge does not claim exactness for
that object.

Internal `refs/etymon/*` collection refs are not exported.

## Commands and reports

Both commands accept `--json`. The human report is one line followed by
`skipped ...` lines. The JSON report has the versioned schema from
`docs/JSON.md` and carries `blobs`, `trees`, `commits`, `tags`, `refs`,
`skipped` and `clean`.

## Tests

`crates/etymon-git/tests/roundtrip.rs` uses the real `git` command to build:
a repository with a nested tree, an executable, a symlink and an annotated tag;
a merge commit and a gitlink; a commit with an unknown header; and packed
repositories with `OFS_DELTA`, `REF_DELTA`, a v1 pack index and a mix of loose
and packed objects. It imports each one, exports it, compares every reachable
object id and ref, and runs `git fsck --full` on the export. A SHA-256 repository
is checked to be refused.

The CLI test `git_import_and_export_round_trip` runs the same path through the
`etymon` binary.
