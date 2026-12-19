# Packaging

The release workflow builds Linux x86-64 and arm64 archives, a Debian package,
an SBOM, a Homebrew formula and the `ghcr.io/yoanndev90/etymon-server` image. Every archive is checksummed and signed with
Sigstore keyless signing; the signature bundle is published next to it.

## Debian

```sh
packaging/deb/build.sh <staged-release-dir> <amd64|arm64> <version> out.deb
```

The staged directory is the one produced by the release workflow: `etymon`,
`etyemond`, `etymon-server`, `README.md`, `LICENSE` and `CHANGELOG.md`. The script also generates
Bash, Zsh and Fish completions by running the staged binary, so build the
package on the target architecture.

## Homebrew

The formula template is rendered from the release checksums:

```sh
packaging/homebrew/render.sh 0.2.1 <x86_64-sha256> <aarch64-sha256> etymon.rb
```

The result can be copied to a tap. It is Linux-only because the daemon uses
inotify, Unix sockets and Linux workspace backends.

## Cargo

See [cargo/README.md](cargo/README.md). The crates are not on crates.io yet;
`cargo install --git` is the supported path.

## Server

See [../docs/SERVER.md](../docs/SERVER.md), [docker/README.md](docker/README.md)
and [systemd/README.md](systemd/README.md).
