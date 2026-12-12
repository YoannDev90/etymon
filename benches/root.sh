#!/usr/bin/env bash
# What a commit costs in the repository's own working directory, where there is no
# workspace and no overlay: one file changes, the rest should not be read.
#
#   benches/root.sh
#   FILES=5000 COMMITS=10 benches/root.sh
#   FILES=5000 DIRS=500 benches/root.sh     # spread the files over directories
#   DAEMON=1 FILES=5000 benches/root.sh     # start etyemond first
#   DAEMON=0 FILES=5000 benches/root.sh     # ETYMON_NO_DAEMON: no daemon at all
#   (DAEMON=auto, the default, lets the first commit start the daemon)
#   ETY=/tmp/etymon-before benches/root.sh
set -euo pipefail

files=${FILES:-1000}
dirs=${DIRS:-1}
commits=${COMMITS:-20}
daemon=${DAEMON:-auto}
ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")

repo=$(mktemp -d)
trap 'kill "${daemon_pid:-}" 2>/dev/null || true; "$ety" daemon --stop >/dev/null 2>&1 || true; rm -rf "$repo"' EXIT

cd "$repo"
"$ety" init >/dev/null
for d in $(seq 1 "$dirs"); do
  mkdir -p "src/d$d"
done
for i in $(seq 1 "$files"); do
  printf 'fn f%s() {}\n' "$i" > "src/d$(( i % dirs + 1 ))/f$i.rs"
done
if [ "$daemon" = 1 ]; then
  "$ety" daemon >/dev/null 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 300); do
    [ -S .etymon/etyemond.sock ] && break
    sleep 0.01
  done
elif [ "$daemon" = 0 ]; then
  export ETYMON_NO_DAEMON=1
fi

"$ety" commit -m base >/dev/null

start=$(date +%s%N)
for i in $(seq 1 "$commits"); do
  printf '// %s\n' "$i" >> "src/d$(( i % dirs + 1 ))/f$i.rs"
  "$ety" commit -m "c$i" >/dev/null
done
end=$(date +%s%N)

awk -v d=$(( (end - start) / 1000000 )) -v n="$commits" -v f="$files" -v w="$daemon" \
  'BEGIN {printf "%s files, watched=%s: %.1f ms per commit\n", f, w, d / n}'
