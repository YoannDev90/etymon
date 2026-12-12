#!/usr/bin/env bash
# Measures `status` on a large worktree, warm and with the stat cache removed.
#
#   benches/status.sh
#   FILES=20000 DIRS=500 RUNS=20 benches/status.sh
#   ETY=/tmp/etymon-before benches/status.sh
set -euo pipefail

files=${FILES:-10000}
dirs=${DIRS:-100}
runs=${RUNS:-10}
ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")

repo=$(mktemp -d)
trap '"$ety" daemon --stop >/dev/null 2>&1 || true; rm -rf "$repo"' EXIT

cd "$repo"
"$ety" init >/dev/null
for d in $(seq 1 "$dirs"); do
  mkdir -p "src/d$d"
done
for i in $(seq 1 "$files"); do
  printf 'fn f%s() {}\n' "$i" > "src/d$(( i % dirs + 1 ))/f$i.rs"
done
"$ety" commit -m base >/dev/null

measure() {
  local label=$1 prepare=$2
  echo "== $label"
  if command -v hyperfine >/dev/null 2>&1; then
    hyperfine --warmup 2 --runs "$runs" --prepare "$prepare" \
      "$ety status" 2>&1 | grep -E 'Time|±|Range'
  else
    local total=0 start end elapsed
    for _ in $(seq 1 "$runs"); do
      eval "$prepare"
      start=$(date +%s%N)
      "$ety" status >/dev/null
      end=$(date +%s%N)
      elapsed=$(( (end - start) / 1000000 ))
      total=$((total + elapsed))
    done
    awk -v t="$total" -v n="$runs" 'BEGIN {printf "Time (mean): %.1f ms ± 0 ms\n", t / n}'
  fi
  echo
}

measure "status, warm (stat cache present)" ""
measure "status, cold (stat cache removed)" "rm -f .etymon/index"
