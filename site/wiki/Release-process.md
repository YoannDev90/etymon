<!-- etymon-source: contributing/release.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

Releases are cut from a tag. The tag is the release: the workflow builds, tests,
packages and publishes, so there is no separate upload step.

## Versioning

The command-line tools use semantic versioning. The repository header keeps its
own format version, independent of the package version.

- a patch release fixes behaviour without changing the format or the CLI;
- a minor release adds commands, flags or output fields in a compatible way;
- a major release changes the format, the JSON schema or removes a command.

The JSON schema has its own integer (`schema: 1`). A change that removes or
renames a field is a schema change, even when the package version is minor.

## Before the tag

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
npm --prefix site run build
```

Then:

1. Move the `[Unreleased]` section of `CHANGELOG.md` under the new version and
   date.
2. Bump `version` in `Cargo.toml` for the workspace and the two binaries.
3. Update any version in the site or the README that names the current release.
4. Commit with a message that names the version.
5. Tag the commit:

```sh
git tag -a v0.2.0 -m "etymon 0.2.0"
git push origin main
git push origin v0.2.0
```

A pre-release tag containing `-rc.`, `-beta.` or `-alpha.` is published as a
GitHub pre-release. The same workflow builds it.

## What the workflow does

`.github/workflows/release.yml` runs on `push` of a tag matching `v*`:

1. checks out the tag;
2. installs the stable Rust toolchain;
3. runs `cargo test --workspace --locked`;
4. builds `etymon-cli` and `etymon-daemon` in release mode;
5. stages:

```text
etymon-v0.2.0-linux-x86_64/
  etymon
  etyemond
  README.md
  LICENSE
  CHANGELOG.md
```

6. creates `etymon-v0.2.0-linux-x86_64.tar.gz` and its `.sha256`;
7. creates the GitHub release with generated notes.

The workflow has `contents: write` and uses the repository token. No external
secret is required.

## After the tag

```sh
# Verify the published asset
curl -LO https://github.com/YoannDev90/etymon/releases/download/v0.2.0/etymon-v0.2.0-linux-x86_64.tar.gz
curl -LO https://github.com/YoannDev90/etymon/releases/download/v0.2.0/etymon-v0.2.0-linux-x86_64.tar.gz.sha256
sha256sum -c etymon-v0.2.0-linux-x86_64.tar.gz.sha256
tar -tzf etymon-v0.2.0-linux-x86_64.tar.gz
```

Then install it and run a smoke test:

```sh
tar -xzf etymon-v0.2.0-linux-x86_64.tar.gz
./etymon-v0.2.0-linux-x86_64/etymon --version
mkdir /tmp/etymon-release-smoke && cd /tmp/etymon-release-smoke
/path/to/etymon init
/path/to/etymon status
/path/to/etymon fsck
```

## If the workflow fails

The release exists only after the workflow succeeds. If it fails:

- fix the problem on `main`;
- delete the tag locally and remotely;
- tag the fixed commit again.

```sh
git tag -d v0.2.0
git push origin :refs/tags/v0.2.0
```

Do not move a tag that has a published release: consumers may already have the
archive and its checksum.

## Documentation release

The site is published by the Pages workflow from `main`, not from the release
tag. Publishing the site before or after the tag is fine; the site describes the
current `main`. If a release changes a command, update the site in the same pull
request that changes the command, so the published docs and the release agree.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
