<!-- etymon-source: start/everyday-workflow.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

etymon keeps the common loop small. You edit files, `status` tells you what the
working directory changed, `commit` records it, and `log` or `review` reads it.
Branches are refs; a checkout is a workspace; integration is a merge that is
checked against the semantic index.

## The loop

```sh
# 1. See what changed
etymon status

# 2. Record it
etymon commit -m "Explain the change in one line"

# 3. Read the result
etymon log --limit 5
```

`status` compares the working directory with the tip of the branch `HEAD`
follows. It reports additions, modifications and deletions. The comparison uses
the stat cache when the daemon is running and a full scan when it is not; both
paths must produce the same tree.

## Branch before you experiment

```sh
etymon branch feature/login
etymon branch
```

`branch NAME [START]` creates the ref at `START`, or at the commit `HEAD`
follows. The command is idempotent for the same target. A different target is an
error, not a silent move.

To work in a separate directory without copying the repository:

```sh
mkdir ../login
etymon checkout feature/login ../login
cd ../login
```

The directory carries a marker and an overlay under
`.etymon/workspaces/<id>/`. A commit from inside it advances the branch and
leaves the workspace clean.

## Commit from a workspace

```sh
# still inside ../login
printf 'pub fn login() {}\n' > login.rs
etymon status
etymon commit -m "Add login entry point"
```

If the branch moved while you were editing, the workspace refuses to commit. The
base it recorded is no longer the tip, and folding onto the new tip would
overwrite someone else's work. The fix is to read the new tip and rebase your
change, not to force the commit.

## Review before integrating

```sh
# from the repository, or from a workspace
etymon review feature/login
etymon review --once --view impact feature/login
```

`review` opens three screens: **impact** (what the change reaches), **changes**
(the semantic diff by file and symbol), and **queue** (branches with commits
`main` does not have). The queue is ordered by what cannot wait: blocked first,
then ready, then the rest.

Keys:

| Key | Action |
| --- | --- |
| `1` `2` `3` | impact, changes, queue |
| `Tab`, `Shift-Tab` | next or previous screen |
| `j` `k`, arrows | move |
| `Enter` | open the selected change or file |
| `a` | mark the selected branch ready, or take the mark back |
| `q`, `Esc` | quit |

`--once` draws one frame and prints it, which is what CI and tests use.

## Mark and integrate

```sh
etymon approve feature/login
etymon approve --drop feature/login
etymon integrate feature/login
etymon integrate --all
```

Marking says "this change is right". Integrating moves files and can fail on a
merge. Keeping the two decisions separate lets a reviewer approve a dozen agent
branches quickly and let the merge happen once.

`integrate --all` consumes `.etymon/ready` in order. It rewrites the list after
each merge and stops at the first branch that cannot be merged. That branch is
marked `blocked`; everything after it stays ready. `history::blockers` runs the
merge without writing to find the file and lines, so the screen never shows a
stale reason.

## Offline commits

When the daemon is unreachable, a client can still commit locally and send the
entry later:

```sh
etymon commit --offline -m "Queue this while the daemon is down"
etymon sync
```

`--offline` writes the entry to the local outbox instead of appending it to the
shared log. `sync` sends queued entries through the daemon. Without a daemon the
client appends under the segment lock, so a single agent does not need the
daemon at all.

## Reflog and recovery

```sh
etymon reflog
etymon reflog main
```

The reflog shows how a ref moved, newest first. It is a projection of the
operation log, not a separate file. A commit that is no longer reachable from a
branch can still be found through the reflog until a collection epoch passes.

## Run a command inside a workspace

```sh
etymon workspace list
etymon workspace exec <workspace-id> -- cargo test
etymon workspace exec <workspace-id> --timeout 60 --memory-mb 512 --procs 128 -- cargo test
```

`workspace exec` runs the command with the workspace root as its working
directory and sets `ETYMON_WORKSPACE`, `ETYMON_AGENT`, `ETYMON_BASE` and
`ETYMON_BRANCH`. It is a runner, not a sandbox: the mount, network and resource
limits are separate flags and require the host facilities.

## A safe daily sequence

```sh
etymon daemon              # optional; one writer for concurrent agents
etymon status
etymon commit -m "..."
etymon review --once --view changes
etymon approve "$(etymon branch --json | jq -r '.branches[-1].name')"
etymon integrate --all
etymon fsck
```

`fsck` is cheap enough to run at the end of a session. It verifies every object,
ref and change, and reports unreachable objects without treating them as
corruption.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
