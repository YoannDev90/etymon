#!/usr/bin/env bash
# What a commit costs in the repository's own working directory, where there is no
# workspace and no overlay: one file changes, the rest should not be read.
#
#   benches/root.sh
#   FILES=5000 COMMITS=10 benches/root.sh
#   FILES=5000 DIRS=500 benches/root.sh     # spread the files over directories
#   ETY=/tmp/etymon-before benches/root.sh
set -euo pipefail

files=${FILES:-1000}
dirs=${DIRS:-1}
commits=${COMMITS:-20}
ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")

repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT

cd "$repo"
"$ety" init >/dev/null
for d in $(seq 1 "$dirs"); do
  mkdir -p "src/d$d"
done
for i in $(seq 1 "$files"); do
  printf 'fn f%s() {}\n' "$i" > "src/d$(( i % dirs + 1 ))/f$i.rs"
done
"$ety" commit -m base >/dev/null

start=$(date +%s%N)
for i in $(seq 1 "$commits"); do
  printf '// %s\n' "$i" >> "src/d$(( i % dirs + 1 ))/f$i.rs"
  "$ety" commit -m "c$i" >/dev/null
done
end=$(date +%s%N)

awk -v d=$(( (end - start) / 1000000 )) -v n="$commits" -v f="$files" \
  'BEGIN {printf "%s files: %.1f ms per commit\n", f, d / n}'
