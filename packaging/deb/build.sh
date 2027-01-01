#!/usr/bin/env bash
# Builds a Debian package from a staged release directory.
#
# usage: build.sh <stage-dir> <deb-arch> <version> <output.deb>
set -euo pipefail

stage=${1:?stage directory}
arch=${2:?deb architecture}
version=${3:?version}
output=${4:?output path}
version=${version#v}

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/doc/etymon"
mkdir -p "$root/usr/share/bash-completion/completions"
mkdir -p "$root/usr/share/zsh/vendor-completions"
mkdir -p "$root/usr/share/fish/vendor_completions.d"
mkdir -p "$root/usr/share/man/man1"

install -m 0755 "$stage/etymon" "$root/usr/bin/etymon"
"$stage/etymon" completion bash > "$root/usr/share/bash-completion/completions/etymon"
"$stage/etymon" completion zsh > "$root/usr/share/zsh/vendor-completions/_etymon"
"$stage/etymon" completion fish > "$root/usr/share/fish/vendor_completions.d/etymon.fish"
"$stage/etymon" man --out "$root/usr/share/man/man1" 2>/dev/null
gzip -9 -n "$root/usr/share/man/man1/"*.1
install -m 0755 "$stage/etyemond" "$root/usr/bin/etyemond"
if [ -x "$stage/etymon-server" ]; then
  install -m 0755 "$stage/etymon-server" "$root/usr/bin/etymon-server"
fi
install -m 0644 "$stage/README.md" "$root/usr/share/doc/etymon/README.md"
install -m 0644 "$stage/LICENSE" "$root/usr/share/doc/etymon/LICENSE"
install -m 0644 "$stage/CHANGELOG.md" "$root/usr/share/doc/etymon/CHANGELOG.md"

cat > "$root/DEBIAN/control" <<EOF
Package: etymon
Version: $version
Section: vcs
Priority: optional
Architecture: $arch
Maintainer: YoannDev90 <maintainers@etymon.invalid>
Depends: libc6
Homepage: https://github.com/YoannDev90/etymon
Description: Version control that understands your code
 Etymon stores objects by content hash and tracks symbols and structure,
 so a moved or renamed function is still recognized as the same function.
 It ships the etymon command line, the etyemond daemon and the
 multi-repository etymon-server.
EOF

mkdir -p "$(dirname "$output")"
dpkg-deb --build --root-owner-group "$root" "$output" >/dev/null
echo "$output"
