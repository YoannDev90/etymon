<!-- etymon-source: start/install.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

## Supported platforms

The release workflow currently builds a Linux x86-64 archive. The daemon and the
workspace backends use Linux facilities: Unix sockets, `inotify`, `btrfs`
subvolumes and `overlayfs`. Other Unix systems can build the client, but the
daemon and the copy-on-write backends are not promised there.

The minimum supported Rust version is **1.89**. That is the version used by the
MSRV CI job, and it is the version that first provided the file-locking API and
let-chains the repository uses.

## Download a release

```sh
mkdir -p ~/bin
cd /tmp
curl -LO https://github.com/YoannDev90/etymon/releases/download/v0.2.0/etymon-v0.2.0-linux-x86_64.tar.gz
curl -LO https://github.com/YoannDev90/etymon/releases/download/v0.2.0/etymon-v0.2.0-linux-x86_64.tar.gz.sha256
sha256sum -c etymon-v0.2.0-linux-x86_64.tar.gz.sha256
tar -xzf etymon-v0.2.0-linux-x86_64.tar.gz
install -m 0755 etymon-v0.2.0-linux-x86_64/etymon ~/bin/etymon
install -m 0755 etymon-v0.2.0-linux-x86_64/etyemond ~/bin/etyemond
```

Check the two binaries:

```console
$ etymon --version
etymon 0.2.0
$ etyemond --version
etyemond 0.2.0
```

The archive also contains `README.md`, `CHANGELOG.md`, `LICENSE`, and the
release notes. Keep the checksum file if you install the binaries somewhere
shared; it is the only thing that ties the archive to the release.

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

The CLI does not ship completion scripts yet. `etymon <command> --help` and
`etymon help` are the reference. A useful shell alias while learning:

```sh
alias em='etymon'
alias ems='etymon status'
```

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

Replace both binaries together. `etymon` and `etyemond` speak the same control
protocol and are versioned together. A daemon left running from an older release
should be stopped before the upgrade:

```sh
etymon daemon --stop
```

Then install the new binaries and run:

```sh
etymon fsck
```

The on-disk format is versioned independently of the package version. The
current header is format 3. A repository written by an older format is opened
with the compatible decoder; `repack` rewrites objects with the current format.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
