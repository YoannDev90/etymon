<!-- etymon-source: guides/hooks.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

A hook is a script the client runs at a fixed moment, as in Git. It is how a
repository enforces its own rules: format the code, refuse a message without a
ticket number, run the tests before a push.

## Install one

A hook is an executable file under `.etymon/hooks/`:

```sh
cat > .etymon/hooks/pre-commit <<'SH'
#!/bin/sh
cargo fmt --all -- --check || {
  echo "run cargo fmt" >&2
  exit 1
}
SH
chmod +x .etymon/hooks/pre-commit
```

A file that is missing, not a regular file, or not executable simply does not
run. Hooks are local metadata: they are never cloned, fetched, pushed, exported
or backed up, and they are code that runs with your permissions.

## The five hooks

| Hook | Runs | Failure |
| --- | --- | --- |
| `pre-commit` | before the commit object is written | stops the commit |
| `commit-msg` | with the message file, before the commit | stops the commit |
| `post-commit` | after the commit is recorded | warns |
| `pre-push` | when the push would move something, before any upload | stops the push |
| `post-merge` | after `integrate` or `pull` merges | warns |

`commit-msg` receives the path of `.etymon/COMMIT_EDITMSG` and may rewrite it:

```sh
#!/bin/sh
grep -q '^Refs: ' "$1" || echo "Refs: none" >> "$1"
```

`post-commit` and `post-merge` receive the commit id; `pre-push` receives the
remote name and address. Every hook gets `ETYMON_HOOK`, `ETYMON_ROOT` and
`ETYMON_BRANCH`, and runs in the tree being committed.

`pre-push` runs after the client has read the remote refs and checked that the
push is a fast-forward, and before it uploads anything. It also gets
`ETYMON_PUSH_OLD`, `ETYMON_PUSH_NEW` and `ETYMON_PUSH_TAGS`, so it can see what
would move. A push that would change nothing prints `everything up to date` and
does not run the hook.

## Skip them

```sh
etymon commit -m "wip" --no-verify
ETYMON_NO_HOOKS=1 etymon push
```

`--no-verify` skips the hooks that can abort that command. Advisory hooks still
run, so a `post-commit` that records something is not dropped. `ETYMON_NO_HOOKS`
turns every hook off for the process.

## List and test

```sh
etymon hook
etymon hook run pre-commit
```

`etymon hook` shows each hook, whether it is installed and where it lives;
`etymon hook run` runs one by hand and exits with its status, which is how to
test a hook without making a commit. `docs/HOOKS.md` is the reference.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
