# AGENTS.md

Repository knowledge for future sessions. Keep it short and current.

## What this is

`etymon` is a version control system that understands code, built for humans and
for many parallel agents. Two binaries: `etymon` (CLI, `etymon-cli`) and
`etymond` (daemon, `etymon-control`). Rust workspace, edition 2024.

## Build and test

The toolchain is managed by `mise`. In a fresh shell, put the shims on `PATH`
first, otherwise `cargo` is not found:

```sh
export PATH="$HOME/.local/share/mise/shims:$HOME/.local/bin:$PATH"
mise install            # rust + cargo tools
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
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
- `unsafe` is denied workspace-wide, except in `etymon-storage` and
  `etymon-workspace`, which spell out their lint set explicitly because Cargo
  cannot inherit workspace lints and override one of them.
- Golden vectors are checked in. An encoding change must update them in the same
  commit, and the diff is the review.
