<!-- etymon-source: start/install.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

## Supported platforms

The release workflow builds Linux x86-64 and arm64 archives, a Debian package
and a Homebrew formula. The daemon and the workspace backends use Linux
facilities: Unix sockets, `inotify`, `btrfs` subvolumes and `overlayfs`. Other
Unix systems can build the client, but the daemon and the copy-on-write
backends are not promised there.

The minimum supported Rust version is **1.89**. That is the version used by the
MSRV CI job, and it is the version that first provided the file-locking API and
let-chains the repository uses.

## One-command install

The installer reads the latest release, verifies the archive SHA-256 and
installs `etymon` and `etyemond` together:

```sh
curl -fsSLO https://raw.githubusercontent.com/YoannDev90/etymon/main/install.sh
sh install.sh
```

A user install goes to `~/.local/bin`; root installs to `/usr/local/bin`.
`--dir DIR` chooses another directory, and `--auto-update` installs a daily
systemd timer. `ETYMON_VERSION` pins a release.

## Download a release

Choose `x86_64` or `aarch64` for your machine:

```sh
mkdir -p ~/bin
cd /tmp
arch="$(uname -m)"   # x86_64 or aarch64
version="0.3.0"
stage="etymon-v${version}-linux-${arch}"
curl -LO "https://github.com/YoannDev90/etymon/releases/download/v${version}/${stage}.tar.gz"
curl -LO "https://github.com/YoannDev90/etymon/releases/download/v${version}/${stage}.tar.gz.sha256"
sha256sum -c "${stage}.tar.gz.sha256"
tar -xzf "${stage}.tar.gz"
install -m 0755 "${stage}/etymon" ~/bin/etymon
install -m 0755 "${stage}/etyemond" ~/bin/etyemond
```

The release also publishes `etymon.rb` for a Homebrew tap and a `.deb` package.
On Debian or Ubuntu:

```sh
sudo apt install ./etymon-v0.3.0-linux-x86_64.deb
```

Check the two binaries:

```console
$ etymon --version
etymon 0.3.0
$ etyemond --version
etyemond 0.3.0
```

The archive also contains `README.md`, `CHANGELOG.md` and `LICENSE`. Every
archive, package and SBOM has a `.sha256` file and a Sigstore `.bundle`. Verify a
bundle with `cosign verify-blob --bundle <file>.bundle <file>`.

## Build from source

```sh
git clone https://github.com/YoannDev90/etymon
cd etymon
cargo build --release --locked
./target/release/etymon --version
```

The workspace uses Rust edition 2024 and `rust-version = "1.89"`. If you use
`rustup`:

```sh
rustup toolchain install 1.89
cargo +1.89 build --release --locked
```

`mise.toml` lists the tools used by the maintainers, but a plain `rustup`
toolchain is enough. `unsafe` is denied workspace-wide; the one exception is
the CLI's `SIGPIPE` restore, marked with an `allow` and a comment.

## Where the binaries look

`etymon` finds the repository by walking up from the current directory and
looking for `.etymon/repo`. A workspace can live outside its repository; the
workspace marker is then the only way to find it.

The daemon socket is:

```text
<repo>/.etymon/etyemond.sock
```

## Shell completion

`etymon completion <shell>` prints a completion script. For Bash:

```sh
etymon completion bash > ~/.local/share/bash-completion/completions/etymon
```

Zsh, Fish, Elvish and PowerShell are accepted too. `etymon <command> --help`
and `etymon help` remain the reference.

## First checks

```sh
etymon --help
etymon init /tmp/etymon-smoke
cd /tmp/etymon-smoke
etymon status
etymon fsck
```

`fsck` on a new repository should report no errors. If it does, keep the
repository and the output; that is a bug report with everything needed to
reproduce it.

## Upgrading

`etymon update` replaces both binaries together. It reads the latest release,
verifies the archive checksum and stages the new files before renaming them into
place. `--check` reports without installing; `--dir` and `--version` narrow the
operation.

```sh
etymon update
etymon update --check
```

A running daemon keeps the old binary. Stop it after the update so the next
command starts the new `etyemond`:

```sh
etymon daemon --stop
etymon fsck
```

The on-disk format is versioned independently of the package version. The
current header is format 3. A repository written by an older format is opened
with the compatible decoder; `repack` rewrites objects with the current format.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
