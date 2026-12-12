#!/usr/bin/env bash
# Measures the large-worktree shape: `status` and one commit at 50k files.
# Reuses the smaller benchmarks so the workload and the cache handling stay the
# same.
#
#   benches/scale.sh
#   FILES=50000 DIRS=500 RUNS=2 benches/scale.sh
#   ETY=/tmp/etymon-before benches/scale.sh
set -euo pipefail

files=${FILES:-50000}
dirs=${DIRS:-500}
runs=${RUNS:-3}
ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")

if [ ! -x "$ety" ]; then
  echo "no $ety: run cargo build --release -p etymon-cli first" >&2
  exit 1
fi

echo "== $files files in $dirs directories"
FILES="$files" DIRS="$dirs" RUNS="$runs" ETY="$ety" benches/status.sh
echo
FILES="$files" DIRS="$dirs" COMMITS=1 DAEMON=0 ETY="$ety" benches/root.sh
