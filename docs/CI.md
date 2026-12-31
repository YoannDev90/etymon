# Run etymon in CI

The repository ships a composite action, so a workflow does not have to write its
own install step:

```yaml
name: semantic gate
on: pull_request

jobs:
  api:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - name: Import the Git checkout
        uses: YoannDev90/etymon/action@v0.5.0
        with:
          command: log
          args: --oneline --limit 1
          import: "true"

      - name: Refuse a silent public API break
        uses: YoannDev90/etymon/action@v0.5.0
        with:
          command: api-diff
          args: ${{ github.event.pull_request.base.sha }} ${{ github.event.pull_request.head.sha }} --check
```

`actions/checkout` must fetch enough history for the two revisions the job
compares: `fetch-depth: 0` is the simple answer, a deeper shallow clone is the
cheap one.

## Inputs

| input | default | what it does |
| --- | --- | --- |
| `version` | `latest` | release tag to install, such as `v0.5.0` |
| `command` | `doctor` | the etymon subcommand to run |
| `args` | empty | arguments for the command, split on whitespace |
| `import` | `false` | run `etymon init` and `etymon git import .git` first |
| `dir` | empty | where to install the binaries; empty means `$RUNNER_TEMP/etymon/bin` |

The action installs through `install.sh`, which verifies the archive's SHA-256
against the release checksum before anything runs. Nothing in it is privileged:
it reads the workspace, writes the binaries into a temporary directory and adds
that directory to `PATH`.

## Why `import` is a separate step

`etymon git import .git` translates the whole Git object database, which is
linear in repository size and takes seconds to minutes. Run it once per job, in
its own step, and let the commands that follow reuse the result:

- a job that only runs `doctor` or `map` on an Etymon repository does not need it;
- a job that gates on `api-diff` against a plain Git checkout needs it exactly
  once, before the comparison.

The import is idempotent: objects are content-addressed, so a rerun after a
crash continues instead of starting over. It is not incremental across jobs
though. If the translation is slow enough to hurt, cache `.etymon` keyed by the
commit being imported:

```yaml
      - uses: actions/cache@v4
        with:
          path: .etymon
          key: etymon-${{ github.sha }}
```

## Gating on a semantic change

`api-diff --check` exits non-zero when the public surface moved, which is the
gate most repositories want on a pull request. The output is the same document
`etymon api-diff` prints, so a reviewer reads the same lines the job refused.

Other commands are already suitable for a gate:

- `etymon doctor` — non-zero when a check fails;
- `etymon fsck` — non-zero when an object does not re-encode or a root is
  missing, and `--audit-key` adds the signature check;
- `etymon api-diff OLD NEW --check` — non-zero when the public surface moved.

Some commands are reports and always succeed: `etymon conflicts`, `etymon
dead-code` and `etymon origin`. Parse their `--json` output if a job has to act
on them, and let the job decide what counts as a failure.

## Pinning

`@v0.5.0` pins the action to a release. `@main` is convenient and moves under
you, which is the wrong default for a gate. The binaries the action installs are
chosen by `version` independently of the ref the action came from, so pin both
when the gate must be reproducible:

```yaml
      - uses: YoannDev90/etymon/action@v0.5.0
        with:
          version: v0.5.0
```
