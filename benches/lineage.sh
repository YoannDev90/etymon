#!/usr/bin/env bash
# Measures `history`, `blame` and `semantic-diff --worktree` on a synthetic
# repository.
#
# Shape: FILES modules, COMMITS revisions touching five modules each, and three
# files of 400 functions. One big file is touched after the generated history,
# so `blame` has a changed path to read.
#
#   benches/lineage.sh
#   FILES=50000 COMMITS=20 RUNS=3 benches/lineage.sh
#   ETY=/tmp/etymon-before benches/lineage.sh
set -euo pipefail

files=${FILES:-50000}
commits=${COMMITS:-20}
runs=${RUNS:-3}
warm=${WARM:-1}
ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")

if [ ! -x "$ety" ]; then
  echo "no $ety: run cargo build --release -p etymon-cli first" >&2
  exit 1
fi

repo=$(mktemp -d)
trap '"$ety" daemon --stop >/dev/null 2>&1 || true; rm -rf "$repo"' EXIT

echo "== shape: $files files, $commits commits, 3 x 400 functions"
ETY="$ety" benches/generate.sh "$repo" "$files" "$commits" >/dev/null
cd "$repo"

# Touch one big file after the generated history, so blame reads a changed path.
sed -i 's/let a = x \* 1;/let a = x * 2;/' src/big1.rs
"$ety" commit -m "touch big1" >/dev/null

edit_module() {
  printf 'use crate::tokenize;\n\npub fn scan_1(input: &str) -> usize {\n    tokenize(input) + 1\n}\n\npub fn run_1(input: &str) -> usize {\n    scan_1(input)\n}\n' > src/m1.rs
}

measure() {
  local label=$1 prepare=$2
  shift 2
  echo "== $label"
  if command -v hyperfine >/dev/null 2>&1; then
    hyperfine --warmup 1 --runs "$runs" --prepare "$prepare" "$*" 2>&1 | grep -E 'Time|±|Range'
  else
    # The first run builds the tree cache and the index; the measurement is warm
    # unless WARM=0 asks for the cold first-run cost.
    if [ "$warm" = 1 ]; then
      eval "$prepare"
      "$@" >/dev/null
    fi
    local total=0 start end elapsed
    for _ in $(seq 1 "$runs"); do
      eval "$prepare"
      start=$(date +%s%N)
      "$@" >/dev/null
      end=$(date +%s%N)
      elapsed=$(( (end - start) / 1000000 ))
      total=$((total + elapsed))
    done
    awk -v t="$total" -v n="$runs" 'BEGIN {printf "Time (mean): %.1f ms ± 0 ms\n", t / n}'
  fi
  echo
}

measure "history tokenize (unchanged symbol)" "" "$ety" history tokenize --limit 0
measure "blame src/big1.rs (400 symbols, one touched file)" "" "$ety" blame src/big1.rs --limit 0
measure "semantic-diff --worktree (one edited module)" edit_module "$ety" semantic-diff --worktree
