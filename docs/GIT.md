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
- SHA-1 and SHA-256 object identifiers, selected from the repository config;
- file, executable, symlink, subtree and gitlink modes;
- refs under `refs/`, plus `packed-refs` and symbolic refs (resolved to their
  target object; only `HEAD` keeps its symbolic form);
- `HEAD`, symbolic or detached;
- unknown commit and tag headers, preserved as Etymon `extra` fields;
- a fidelity report that names every ref or object the bridge refused.

It also covers:

- alternate object stores: `objects/info/alternates` is followed, including
  chained alternates, for both loose objects and packs;
- Git LFS pointers, expanded from the local `.git/lfs/objects` cache with
  `--lfs`; a missing or invalid cached object keeps the pointer and adds a note
  to the report;
- packed export: `--pack` writes a PACK v2 file and its v2 index instead of loose
  objects.

It does not cover:

- fetching a submodule that is not checked out, unless `--fetch-submodules` is
  given: without it, gitlinks are preserved and checked-out submodules are
  imported, while a missing one is reported;
- grafts and replace semantics;
- fetching LFS objects from a remote LFS server. Only the local cache is read.

Those are refused or reported, never guessed. A ref whose object cannot be
resolved from a loose object, a local pack or an alternate is listed in the
report; the command exits with an error when no ref could be imported.

Import translates objects itself and then appends its single `ref.updated`
entry, so it never takes the log writer lock while a daemon is running: it sends
the entry to the daemon when one answers, as a commit does, and appends under the
segment lock itself when none does. It does not start a daemon, because a
migration has no index to build and should not leave a process behind. The one
visible difference is the actor the daemon records: it names the authenticated
principal rather than `git-import`.

## Living next to `.git`

`etymon init` in a Git checkout writes `.etymon` beside `.git`, and the scan skips
a `.git` directory or file at any depth, so the Git database is never recorded as
repository content. Git never tracks it either. A `.git` file is the pointer a
checked-out submodule carries: it is metadata, and the submodule itself is
imported as a child repository.

## Submodules

A gitlink stays a gitlink in the parent tree, and `.gitmodules` is imported as
ordinary content. When the source worktree has the submodule checked out, its
history is imported into a separate Etymon repository under
`.etymon/submodules/<sha256(path)>` inside the parent repository. The parent
tree keeps the raw Git identifier, so the parent round-trip is unchanged. The
child repository is a normal Etymon repository: `fsck`, `gc`, remotes and the
Git bridge work on it independently.

The import is recursive. A submodule of a submodule gets its own child
repository under the child's `.etymon/submodules`, and the report's
`submodules` count includes every level. A canonical-path stack stops a direct
loop, and a 32-level depth guard stops a longer cycle; either is reported as a
skipped submodule, never followed forever. A path in `.gitmodules` that escapes
the source worktree is refused. The parser accepts quoted paths and URLs,
comments and escaped characters, and the URL stack stops a remote cycle that a
canonical path cannot see.

Local submodules are imported when they are checked out. Remote submodules are
not fetched implicitly: run `git submodule update --init --recursive` in the
source first, or pass `--fetch-submodules`. That opt-in flag delegates the
clone, the credential helper and the LFS smudge filters to Git, and enables
Git's local `file` transport for local submodules. It executes Git on the source
repository, so it is never implicit.

Export writes each imported child repository into its path under the target
worktree, then leaves the parent gitlink and `.gitmodules` in place. The child
uses Git's submodule layout: its gitdir lives in the parent
`.git/modules/<path>`, and `sub/.git` is a file naming that gitdir, so
`git -C sub` works after export. A parent exported to
a bare repository reports its submodules as skipped, because there is no
worktree path to hold them. A gitlink with no imported child repository is
reported, not guessed. The parent `.gitmodules` blob is written into a
non-bare target so a later `git submodule` command can read it.

The child repositories are not part of the parent object store. `etymon fsck
--recursive` and `etymon gc --recursive` traverse them; `etymon backup` includes
their durable `.etymon` state as nested repositories. A gitlink whose target
commit is not named by any child ref is imported from the gitlink itself: the
child keeps an internal `refs/etymon/gitlink/<oid>` ref, which export includes
so the target object is written. Run a child command directly when it needs
child-only output.

## Import

```sh
etymon git import /path/to/git-worktree
etymon git import --fetch-submodules /path/to/git-worktree
```

The first import requires an empty Etymon repository. Later imports update the
refs that moved, add the objects that are new, and delete the refs the sidecar
records but the source no longer has. Each import appends at most one log entry
containing only the `ref.updated` operations that differ from the local state;
an unchanged repository appends nothing. `HEAD` is written after the entry.

The import is resumable without a journal: every object is content-addressed and
written atomically, so rerunning an interrupted walk skips the objects already
present and continues with the missing ones. A ref update is applied only after
all its objects are written, so a crash leaves a valid prefix, not a half ref.

Objects come from loose files first. When a loose file is absent, the bridge
reads `objects/pack/*.idx`, finds the offset, inflates the PACK entry and follows
`OFS_DELTA` and `REF_DELTA` bases. Deltas may chain and may cross packs; a base
may also be loose. The reconstructed object is hashed with the repository's
object format and must match the id the index and the tree or commit named. The
index checksum and the pack trailer are checked with the same hash when the index
is loaded.

The same lookup also searches `objects/info/alternates`, recursively, so a
repository cloned with `--shared` imports its shared objects. A relative
alternate is resolved against the object directory that names it, as Git does.

`etymon git import --lfs` replaces an LFS pointer blob with the content of
`<git-dir>/lfs/objects/<aa>/<bb>/<sha256>` when that file exists and hashes to the
pointer's oid and length. Expansion changes the blob, so exporting that history
writes the content, not the pointer: this is deliberately lossy. A missing or
invalid cached object leaves the pointer in place and is listed in the report;
`--lfs --strict` makes that a hard error instead.

The object format is read from `objectformat` under `[extensions]` in the Git
config, defaulting to SHA-1. Import records it in `.etymon/git` as
`etymon-git: 1` and `hash: sha1` or `hash: sha256`; export reads the sidecar and
writes the matching Git config. An unknown format is refused, and a ref or tree
entry whose identifier length disagrees with the configured format is malformed,
not guessed.

A gitlink stays in the parent tree: the raw Git identifier is stored at the start
of the Etymon tree entry's identifier (20 bytes for SHA-1, 32 for SHA-256), with
the rest zero. The target is not a parent object; a checked-out submodule is
imported into a child Etymon repository under `.etymon/submodules/<sha256(path)>`.
`--fetch-submodules` delegates a remote fetch to Git. Export reads the raw
identifier back with the repository's width and writes each child into
`.git/modules/<path>`; a bare export reports submodules as skipped. A gitlink
created by Etymon itself has no raw Git identifier, so exporting it is refused
rather than invented.

A tree mode is read by its type and its execute bit, not by an exact string:
git.git's early history carries `100664`, a regular file with the group-write bit
set, which Git's own `fsck` warns about and its reader treats as `100644`. Such an
entry is imported as a regular file, and the bit is gone on export, because the
format has no place for it.

An unsupported mode or ref is listed in the report and skipped. Objects already
written before a later failure stay in the store as unreachable objects; `fsck`
lists them and `gc` can remove them.

The commit walk uses an explicit stack, not recursion: its depth is the length of
the history, and a linear history of a few tens of thousands of commits overflows
an 8 MiB stack.

Two kinds of Git header have no place in this format, and neither is a reason to
lose a branch. A header *value* that is not UTF-8 is decoded as Latin-1, which maps
bytes to the first 256 code points one for one, and the field is marked in `extra`
with `etymon-git-latin1-<field>: 1`; export writes those bytes back rather than a
UTF-8 rendering of them. A header *key* this format cannot name (Git allows
`HG:extra` from a Mercurial bridge; this format allows lowercase, digits and `-`)
is kept as `etymon-git-raw-header: <hex key> <hex value>`, one entry per header, in
order. Both markers are bridge metadata: they are not written to Git, and they are
the reason a commit whose author is `David K\xe5gedal` comes back with the same
object id it arrived with.

After an import, `HEAD` is pointed at the branch Git has checked out when this
repository has it and `HEAD` names a branch it does not: importing into a
repository whose work is on `master` otherwise reads as an empty one.

## Export

```sh
etymon git export /path/to/new-worktree
```

The target may be absent, an empty Git worktree (`git init` with no objects,
refs or reflogs), or an empty bare repository. Export writes loose Git objects,
`refs/heads/*`, `refs/tags/*`, `HEAD` and a minimal `config`. Git can then pack
the repository itself. A target that already has objects or refs is refused
rather than mixed with the exported history.

`etymon git export --pack <path>` writes one whole-object PACK v2 file and its
v2 index under `objects/pack/` instead of loose objects. The pack has no deltas;
Git can repack it later. The index carries the CRC of every packed entry, the
pack checksum and its own checksum, so `git fsck` and `git verify-pack` accept it
without an indexing pass. Objects are streamed to a temporary file, so the
exporter does not hold the history in memory; the finished pack is renamed into
place before any ref names it, and a failure leaves no pack and no ref.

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
`submodules`, `skipped` and `clean`. `submodules` counts child repositories at
every nesting level.

## Tests

## Colocated mode

Trying a version control system costs a migration, and that is the reason most
people never try one. A colocated repository removes the cost: `.etymon` sits
beside `.git`, both tools see the same worktree, and nothing in Git's history is
ever rewritten.

```sh
cd existing-git-repo
etymon init --git          # import, then record the link
etymon commit -m "…"       # the commit is a Git commit too
git commit -am "…"         # and this one is visible after the next line
etymon git sync
rm -rf .etymon             # leave: Git is exactly what Git left
```

`init --git` imports the repository, points `.etymon/HEAD` at the branch Git has
checked out, writes `.etymon/colocated` and adds `.etymon/` to
`.git/info/exclude` so `git status` stays clean. It does not modify a Git object,
ref or tracked file.

`.etymon/colocated` is local metadata:

```text
colocated: 1
git: .git
mirror: refs/heads/main <git id> <etymon id>
```

The `mirror:` line is the last Git id written for that ref and the Etymon commit
it came from. It is what makes a mirror cheap and safe:

- **cheap**, because the export starts from the recorded Etymon commit, so it
  encodes the new commit and its tree, not the history behind it;
- **safe**, because a ref whose Git value no longer matches the recorded one
  refuses the mirror. Overwriting a Git commit is the one thing this mode must
  never do; `etymon git sync` is the way forward, and it says so.

A commit in a colocated repository mirrors by default: the objects are written
into `.git/objects`, the branch ref moves, and `git reset --mixed` rewrites Git's
index from `HEAD` so `git status` does not report the previous tree. `git reset`
never touches a file, and a Git that is missing only costs a warning.
`--no-mirror` and `ETYMON_COLOCATED_MIRROR=0` turn the automatic mirror off, for a
script that wants the log alone; `etymon git mirror` repairs a commit that was not
mirrored, and `etymon git sync` imports what Git did.

What a mirror costs is the tree of the new commit: every blob and subtree is
re-encoded to learn its Git id, and only the ones Git does not already have are
written. On a repository of tens of thousands of files that is a noticeable pause
per commit, which is what `ETYMON_COLOCATED_MIRROR=0` is for.

The Git database is metadata: `.git` is skipped by the scan at any depth, and so
is a `.git` file (a worktree or a submodule). The daemon's watcher sees `.git`
change on every commit, so the dirty path drops it too — a colocated commit once
recorded `.git/objects` as content, and the test
`the_git_database_is_not_content_even_when_the_watcher_names_it` is that lesson.

`crates/etymon-git/tests/roundtrip.rs` uses the real `git` command to build:
a repository with a nested tree, an executable, a symlink and an annotated tag;
a merge commit and a gitlink; a commit with an unknown header; packed
repositories with `OFS_DELTA`, `REF_DELTA`, a v1 pack index and a mix of loose
and packed objects; a `--shared` clone that only has alternates; an LFS pointer
with a local cache object; and a strict LFS import whose object is missing. A
SHA-256 repository is packed with `git gc`, imported, exported loose and packed,
and checked with `git fsck`. It imports each one, exports it, compares every
reachable object id and ref, and runs `git fsck --full` on the export. A packed
export is checked with `git verify-pack`, which validates every CRC and the pack
trailer, and compared with the source.
A second import checks that unchanged refs add no entry, and a changed/deleted
ref checks incremental updates. Submodule tests import a local submodule, a
nested local submodule, and a remote URL that is not checked out; the nested
case runs `fetch_submodules` first and checks both child repositories after
export.

The CLI test `git_import_and_export_round_trip` runs the same path through the
`etymon` binary.
