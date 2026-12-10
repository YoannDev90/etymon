# Hooks

A hook is a script the client runs at a fixed moment of a command, as in Git.
Hooks are how a repository enforces its own rules: format the code before a
commit, refuse a message that does not name a ticket, run the tests before a
push, notify something after a merge.

## Where they live

```text
.etymon/hooks/pre-commit
.etymon/hooks/commit-msg
.etymon/hooks/post-commit
.etymon/hooks/pre-push
.etymon/hooks/post-merge
```

A hook runs when the file exists, is a regular file and is executable. Anything
else — a directory, a file without the execute bit, a missing file — is not an
error and does not run. A hook must have a shebang; the client executes the file
directly.

Hooks are local metadata, like `.etymon/HEAD`. They are not cloned, fetched,
pushed, exported, backed up or listed by `fsck`. A repository that arrives from
somewhere else carries none, so installing a hook is a deliberate local act. That
is also why a hook cannot be trusted as a security boundary: it is code that runs
with the permissions of whoever typed the command.

## The five hooks

| Hook | When | A non-zero exit |
| --- | --- | --- |
| `pre-commit` | after the change is known, before the commit object is written | stops the commit |
| `commit-msg` | with the message file, before the commit object is written | stops the commit |
| `post-commit` | after the commit is appended (or queued offline) | warns, the commit stands |
| `pre-push` | when the push would move something, before any object or ref is uploaded | stops the push |
| `post-merge` | after `integrate` or `pull` merged a branch into the worktree | warns, the merge stands |

The order for a commit is `pre-commit`, then `commit-msg`, then the commit, then
`post-commit`. A failing `pre-commit` leaves nothing behind: no objects are
written and the index is untouched, so the same `etymon commit` can be retried
after fixing what the hook complained about.

## Arguments and environment

| Hook | Arguments |
| --- | --- |
| `pre-commit` | none |
| `commit-msg` | path of the message file |
| `post-commit` | the new commit id |
| `pre-push` | remote name, remote address |
| `post-merge` | the merge commit id |

Every hook inherits the client's environment and gets:

- `ETYMON_HOOK`: its own name.
- `ETYMON_ROOT`: the repository root, the directory holding `.etymon`.
- `ETYMON_BRANCH`: the branch being committed or pushed, without `refs/heads/`.
- `ETYMON_PUSH_OLD`, `ETYMON_PUSH_NEW`: the remote tip and the tip being pushed, for `pre-push`.
- `ETYMON_PUSH_TAGS`: the tags the push would move, comma-separated and empty when none.

The working directory is the tree being committed: the workspace root for a
workspace commit, the repository root otherwise.

Standard output and standard error are relayed as they are.

`pre-push` runs once the client has read the remote refs and checked that the
push is a fast-forward, and before it uploads anything. So the hook knows what
would move, a refusal still costs no object upload, and a push that would change
nothing does not run the hook at all: `etymon push` prints `everything up to
date` and exits. Reading the remote refs is one `GET /refs`; it writes nothing.

## The message file

`commit-msg` receives the path of `.etymon/COMMIT_EDITMSG`, which holds the
message exactly as it will be written. A hook may rewrite the file — adding a
trailer, normalising a prefix — and the client reads it back and uses the result.
A hook that deletes the file fails the commit.

`etymon commit -m <message>` takes the message on the command line; there is no
editor, so `prepare-commit-msg` has nothing to prepare and does not exist.

## Skipping hooks

```sh
etymon commit -m "wip" --no-verify
etymon push --no-verify
ETYMON_NO_HOOKS=1 etymon commit -m "wip"
```

`--no-verify` skips the aborting hooks of that one command (`pre-commit` and
`commit-msg` for a commit, `pre-push` for a push). Advisory hooks still run, so a
`post-commit` that records something is not silently dropped. `ETYMON_NO_HOOKS`
turns every hook off for the process; `0`, `false`, `no` and an empty value mean
"hooks are on".

## Listing and running them by hand

```sh
etymon hook
etymon hook list
etymon hook run pre-commit
etymon hook run commit-msg .etymon/COMMIT_EDITMSG
```

`etymon hook` prints one row per hook: name, kind, whether it is installed, and
what it runs for. `etymon hook run` runs one hook with the arguments given and
exits with its status, which is the way to test a hook without making a commit.

## What a hook cannot do

- It cannot change what is committed, only stop it. `pre-commit` runs after the
  tree is planned, so staging files from a hook has no effect; a hook that wants
  a different tree must exit non-zero and let a person fix it.
- It does not run for `etymon sync`: an offline commit already ran its hooks when
  it was created, and replaying it is not a new commit.
- It cannot be installed by a push or a clone. There is no `pre-receive` or
  `update` hook: the daemon and the object plane do not execute repository code.
