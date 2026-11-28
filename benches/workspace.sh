#!/usr/bin/env bash
# Measures workspace creation and status, with the backend and filesystem named.
#
# Usage: benches/workspace.sh [repository] [runs]
#   ETY        binary to measure (default: ./target/release/etymon)
#   MODULES    files in the synthetic repository (default: 200)
#   TARGET     directory for checkouts (default: a sibling of the repository)
set -euo pipefail

# The benchmark creates many workspaces in a row; the per-agent limit is not
# what it measures.
export ETYMON_WORKSPACE_MAX=${ETYMON_WORKSPACE_MAX:-0}

root=${1:-/tmp/etymon-workspace-bench}
runs=${2:-5}
ety=${ETY:-./target/release/etymon}
modules=${MODULES:-200}
target=${TARGET:-$(dirname "$root")/etymon-workspace-out}

if [ ! -x "$ety" ]; then
  echo "no $ety: run cargo build --release -p etymon-cli first" >&2
  exit 1
fi
if [ ! -d "$root/.etymon" ]; then
  ETY="$ety" benches/generate.sh "$root" "$modules" 1
fi

measure() {
  local label=$1
  shift
  local best=999999999
  local total=0
  for _ in $(seq 1 "$runs"); do
    rm -rf "$target"
    local start end elapsed
    start=$(date +%s%N)
    (cd "$root" && "$@") >/dev/null
    end=$(date +%s%N)
    elapsed=$(( (end - start) / 1000000 ))
    total=$((total + elapsed))
    if [ "$elapsed" -lt "$best" ]; then best=$elapsed; fi
  done
  printf '%-32s best %6d ms  mean %6d ms\n' "$label" "$best" "$((total / runs))"
}

echo "== filesystem and backend"
mkdir -p "$target"
df -T "$target" | tail -1
(cd "$root" && "$ety" checkout main "$target") | sed 's/^/  /'
rm -rf "$target"

echo
echo "== creation"
measure "auto" "$ety" checkout main "$target"
ETYMON_MATERIALIZE=copy_file_range measure "copy_file_range" "$ety" checkout main "$target"
ETYMON_MATERIALIZE=copy measure "plain copy" "$ety" checkout main "$target"
# The snapshot backend only works on a btrfs volume with the btrfs tool; it is
# skipped where the checkout directory is not one.
if df -T "$target" | tail -1 | grep -q btrfs; then
  rm -rf "$target"
  if (cd "$root" && "$ety" checkout --backend btrfs main "$target") >/dev/null 2>&1; then
    rm -rf "$target"
    measure "btrfs snapshot" "$ety" checkout --backend btrfs main "$target"
    rm -rf "$target"
  else
    rm -rf "$target"
    echo "btrfs snapshot            skipped (no subvolume here)"
  fi
fi

echo
echo "== status, after auto creation"
rm -rf "$target"
(cd "$root" && "$ety" checkout main "$target") >/dev/null
best=999999999
total=0
for _ in $(seq 1 "$runs"); do
  start=$(date +%s%N)
  (cd "$target" && "$ety" status >/dev/null)
  end=$(date +%s%N)
  elapsed=$(( (end - start) / 1000000 ))
  total=$((total + elapsed))
  if [ "$elapsed" -lt "$best" ]; then best=$elapsed; fi
done
printf '%-32s best %6d ms  mean %6d ms\n' "status" "$best" "$((total / runs))"

echo
echo "== one hundred concurrent creations"
rm -rf "$target"
start=$(date +%s%N)
(cd "$root" && seq 100 | ETYMON_WORKSPACE_MAX=0 xargs -P 100 -I{} "$ety" checkout main "$target/{}" >/dev/null)
end=$(date +%s%N)
printf '%-32s %6d ms total\n' "100 concurrent" "$(( (end - start) / 1000000 ))"

rm -rf "$target"
