#!/usr/bin/env bash
# Measures `integrate` when both branches changed the same files, different
# symbols. The setup is outside the timed region; every run gets a fresh
# repository. The timed command runs under python3 so peak RSS comes from
# wait4's ru_maxrss.
#
#   benches/integrate.sh
#   FILES=1000 CHANGED=50 RUNS=5 benches/integrate.sh
#   ETY=/tmp/etymon-before benches/integrate.sh
set -euo pipefail

files=${FILES:-200}
changed=${CHANGED:-10}
runs=${RUNS:-5}
ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")

if [ ! -x "$ety" ]; then
  echo "no $ety: run cargo build --release -p etymon-cli first" >&2
  exit 1
fi
if [ "$changed" -lt 1 ] || [ "$files" -lt "$changed" ]; then
  echo "need FILES >= CHANGED >= 1" >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ETYMON_NO_DAEMON=1

write_module() {
  local path=$1 index=$2 a_body=$3 b_body=$4
  printf 'pub fn a%s(x: usize) -> usize {\n    %s\n}\n\npub fn b%s(x: usize) -> usize {\n    %s\n}\n' \
    "$index" "$a_body" "$index" "$b_body" > "$path"
}

prepare() {
  local run=$1
  local repo="$work/repo-$run"
  local workspace="$work/feature-$run"

  mkdir -p "$repo/src"
  (
    cd "$repo"
    "$ety" init >/dev/null
    for index in $(seq 1 "$files"); do
      write_module "src/f$index.rs" "$index" "x + $index" "x + $index"
    done
    "$ety" commit -m base >/dev/null
    "$ety" branch feature >/dev/null
    "$ety" checkout feature "$workspace" >/dev/null
  )

  for index in $(seq 1 "$changed"); do
    write_module "$workspace/src/f$index.rs" "$index" "x + $index + 1" "x + $index"
  done
  (cd "$workspace" && "$ety" commit -m feature >/dev/null)

  for index in $(seq 1 "$changed"); do
    write_module "$repo/src/f$index.rs" "$index" "x + $index" "x + $index + 2"
  done
  (cd "$repo" && "$ety" commit -m main >/dev/null)
}

measure() {
  python3 - "$@" <<'PY'
import resource
import subprocess
import sys
import time

start = time.perf_counter()
result = subprocess.run(sys.argv[1:], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
elapsed = (time.perf_counter() - start) * 1000.0
rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss / 1024.0
if result.returncode != 0:
    sys.stderr.write(result.stderr.decode(errors="replace"))
    sys.exit(result.returncode)
print(f"{elapsed:.1f} {rss:.1f}")
PY
}

results="$work/results"
: > "$results"
for run in $(seq 1 "$runs"); do
  prepare "$run"
  if ! measured=$(cd "$work/repo-$run" && measure "$ety" integrate feature); then
    echo "integrate failed on run $run" >&2
    exit 1
  fi
  printf '%s\n' "$measured" >> "$results"
done

printf 'files %s  changed/side %s  runs %s  binary %s\n' \
  "$files" "$changed" "$runs" "$("$ety" --version | awk '{print $2}')"
awk '{ if (NR == 1 || $1 < best) best = $1; total += $1; if ($2 > peak) peak = $2 }
     END { printf "integrate  best %.1f ms  mean %.1f ms  peak RSS %.1f MiB\n", best, total / NR, peak }' \
  "$results"
