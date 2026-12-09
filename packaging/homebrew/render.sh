#!/usr/bin/env bash
# Renders the Homebrew formula with the checksums from a release.
#
# usage: render.sh <version> <x86_64-sha256> <aarch64-sha256> <output.rb>
set -euo pipefail
version=${1:?version}
x86_64=${2:?x86_64 sha256}
aarch64=${3:?aarch64 sha256}
output=${4:?output path}
version=${version#v}
sed \
  -e "s/@@VERSION@@/$version/g" \
  -e "s/@@X86_64_SHA@@/$x86_64/g" \
  -e "s/@@AARCH64_SHA@@/$aarch64/g" \
  "$(dirname "$0")/etymon.rb.template" > "$output"
echo "$output"
