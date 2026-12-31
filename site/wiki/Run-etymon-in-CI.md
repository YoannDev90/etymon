<!-- etymon-source: guides/ci.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`action/action.yml` is a composite action, so a workflow needs no install step of
its own:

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

`actions/checkout` has to fetch both revisions the job compares, which is why the
example asks for the full history. A deeper shallow clone is the cheap answer.

## Inputs

| input | default | what it does |
| --- | --- | --- |
| `version` | `latest` | release tag to install, such as `v0.5.0` |
| `command` | `doctor` | the etymon subcommand to run |
| `args` | empty | arguments for the command, split on whitespace |
| `import` | `false` | run `etymon init` and `etymon git import .git` first |
| `dir` | empty | where to install the binaries; empty means `$RUNNER_TEMP/etymon/bin` |

Installation goes through `install.sh`, which checks the archive against the
release checksum before running anything. The action needs no secret and no
write permission: it reads the workspace and writes the binaries into a
temporary directory.

## Import once per job

`etymon git import .git` translates the whole Git object database, which is
linear in the size of the repository. Run it in its own step and let the commands
that follow reuse the result. It is idempotent, so a rerun after a crash
continues; it is not incremental across jobs. Cache `.etymon` keyed by the commit
if the translation is slow enough to matter.

## What can gate

- `etymon doctor` — non-zero when a check fails.
- `etymon fsck` — non-zero when an object does not re-encode or a root is
  missing; `--audit-key` adds the signature check.
- `etymon api-diff OLD NEW --check` — non-zero when the public surface moved.

`etymon conflicts`, `etymon dead-code` and `etymon origin` are reports and always
succeed; parse their `--json` when a job has to act on them.

## Pin both

`@v0.5.0` pins the action, and `version` picks the binaries the action installs.
Pin both when the gate must be reproducible, and prefer a tag over `@main`.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
