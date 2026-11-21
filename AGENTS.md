# AGENTS.md

Repository knowledge for future sessions. Keep it short and current.

## What this is

`etymon` is a version control system that understands code, built for humans and
for many parallel agents. Two binaries: `etymon` (CLI, `etymon-cli`) and
`etymond` (daemon, `etymon-control`). Rust workspace, edition 2024.

## Build and test

`mise.toml` lists the tools, but the sandbox home directory has been reset and
`mise` is not installed there any more. A rustup toolchain in `~/.cargo` works
just as well and is what the last sessions used:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo deny check
```

`mise` itself lives in `~/.local/bin/mise` and is installed from the GitHub
release tarball, not from a pipe-to-shell script.

The sandbox home directory has been reset at least once, which removes
`~/.local`, `~/.cargo` and `~/.rustup`. If `cargo` disappears, reinstall: fetch
`mise-<tag>-linux-x64.tar.gz` from the mise GitHub releases, copy `mise/bin/mise`
to `~/.local/bin`, then `mise trust && mise install rust`. The cargo helper tools
(`nextest`, `deny`, `audit`, `machete`) compile for several minutes and can wait.

## Where the truth lives

- `docs/FORMAT.md` is normative for every byte on disk. Change it before changing
  an encoder, and regenerate `crates/etymon-core/tests/vectors/vectors.txt`.
- `docs/PLAN.md` holds the architecture and the decisions.
- `docs/OPEN-QUESTIONS.md` holds what is still undecided.

## Conventions

- Encoders are canonical: one logical value, one byte representation. Decoders
  reject anything that is not canonical.
- Unknown headers are preserved; unknown object types and unknown log operations
  are rejected. Never guess.
- `unsafe` is denied workspace-wide. The one place it is allowed is spelled out
  with `#[allow(unsafe_code)]` and a comment: the CLI restores the default
  `SIGPIPE` behaviour so that `etymon log | head` stops quietly.
- Golden vectors are checked in. An encoding change must update them in the same
  commit, and the diff is the review.
