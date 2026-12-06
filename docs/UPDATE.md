# Install and update

The Linux installer and `etymon update` replace both binaries together:
`etymon` and `etyemond` speak the same control protocol and are versioned as a
pair.

## Install with the script

Download the script, read it, then run it:

```sh
curl -fsSLO https://raw.githubusercontent.com/YoannDev90/etymon/main/install.sh
sh install.sh
```

As an unprivileged user the binaries go to `~/.local/bin`; as root they go to
`/usr/local/bin`. Choose another directory with `--dir`:

```sh
sh install.sh --dir "$HOME/bin"
```

The script:

1. detects Linux x86-64 or arm64;
2. reads the latest release from the GitHub API, unless `--version` is given;
3. downloads `etymon-<tag>-linux-<arch>.tar.gz` and its `.sha256`;
4. verifies the SHA-256 before extracting anything;
5. installs `etymon` and `etyemond` with mode `0755`;
6. runs `etymon --version` as a smoke test.

`ETYMON_VERSION`, `ETYMON_INSTALL_DIR` and `ETYMON_REPOSITORY` mirror the
options. `ETYMON_GITHUB_TOKEN` or `GITHUB_TOKEN` raises the GitHub API rate
limit; the token is only sent to `api.github.com`.

## Update

```sh
etymon update
```

The command resolves the latest non-prerelease release, compares it with the
version compiled into the running binary, downloads the matching archive, and
verifies its SHA-256 against the release checksum. A corrupt archive, a missing
asset, an unsupported architecture or a non-writable directory stops before any
installed file is changed.

Useful forms:

```sh
etymon update --check                 # report only
etymon update --version 0.4.0         # a specific release
etymon update --version v0.4.0-rc.1   # a prerelease by tag
etymon update --dir ~/bin             # replace binaries somewhere else
etymon update --force                 # reinstall the same version
etymon update --json                  # machine-readable result
etymon update --quiet                 # no output on success; for timers
```

The new files are staged in the install directory and renamed over the old
ones. If the swap fails, the backups are restored, so the pair is never left
half updated. A running daemon keeps the old inode; stop it after an update so
the next command starts the new `etyemond`:

```sh
etymon daemon --stop
```

`update` verifies the SHA-256 published next to the archive. The release also
publishes Sigstore bundles; verify one manually when that matters:

```sh
cosign verify-blob --bundle etymon-v0.4.0-linux-x86_64.tar.gz.bundle \
  etymon-v0.4.0-linux-x86_64.tar.gz
```

## Automatic updates

Auto-update is opt-in. The installer can create a systemd timer:

```sh
sh install.sh --auto-update
```

As root it writes `/etc/systemd/system/etymon-update.service` and
`etymon-update.timer`; as a user it writes them under
`${XDG_CONFIG_HOME:-~/.config}/systemd/user`. The timer runs once a day with up
to one hour of randomized delay and executes:

```sh
/usr/local/bin/etymon update --quiet
```

Disable it with:

```sh
sudo systemctl disable --now etymon-update.timer
# or, for a user timer:
systemctl --user disable --now etymon-update.timer
```

Without systemd, run `etymon update --quiet` from cron or another scheduler.
The command exits successfully when the installed version is already current.

## Limits

- Releases are Linux-only in v1: x86-64 and arm64.
- The updater reads GitHub's release API, so it needs network access to
  `api.github.com` and `github.com`.
- The checksum is mandatory. A release without a matching `.sha256` asset is
  refused rather than installed unverified.
- The package version and the repository format version are independent. An
  update never migrates a store; use `etymon repack` for that.
- A Debian package install is owned by `dpkg`. Upgrade it with
  `sudo apt install ./etymon-<version>-linux-<arch>.deb` (or the repository's
  package source), not with `etymon update`, so the package database stays
  correct. `etymon update` is for the tarball installer and a manual install.
