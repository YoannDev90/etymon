#!/usr/bin/env bash
# Renders the Homebrew formula with the checksums from a release.
#
# usage: render.sh <version> <linux-x86_64-sha256> <linux-aarch64-sha256> \
#                     <macos-x86_64-sha256> <macos-aarch64-sha256> <output.rb>
set -euo pipefail
version=${1:?version}
linux_x86_64=${2:?linux x86_64 sha256}
linux_aarch64=${3:?linux aarch64 sha256}
macos_x86_64=${4:?macos x86_64 sha256}
macos_aarch64=${5:?macos aarch64 sha256}
output=${6:?output path}
version=${version#v}
sed \
  -e "s/@@VERSION@@/$version/g" \
  -e "s/@@X86_64_SHA@@/$linux_x86_64/g" \
  -e "s/@@AARCH64_SHA@@/$linux_aarch64/g" \
  -e "s/@@MACOS_X86_64_SHA@@/$macos_x86_64/g" \
  -e "s/@@MACOS_AARCH64_SHA@@/$macos_aarch64/g" \
  "$(dirname "$0")/etymon.rb.template" > "$output"
echo "$output"
