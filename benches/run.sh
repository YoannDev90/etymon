#!/usr/bin/env bash
# Measures the commands that matter, cold and warm.
#
# Usage: benches/run.sh [dir]
#   ETY      binary to measure (default: ./target/release/etymon)
#   RUNS     runs per measurement (default: 10)
set -euo pipefail

root=${1:-/tmp/etymon-bench}
ety=${ETY:-./target/release/etymon}
runs=${RUNS:-10}
cache="$root/.etymon/semantic"

if [ ! -d "$root/.etymon" ]; then
  echo "no repository at $root: run benches/generate.sh $root first" >&2
  exit 1
fi

cd "$root"

echo "== semantic-diff, cold (no extract cache)"
hyperfine --warmup 1 --runs "$runs" --prepare "rm -rf $cache" \
  "$ety semantic-diff before main" 2>&1 | grep -E 'Time|±|Range'

echo
echo "== semantic-diff, warm (extract cache present)"
"$ety" semantic-diff before main >/dev/null
hyperfine --warmup 2 --runs "$runs" \
  "$ety semantic-diff before main" 2>&1 | grep -E 'Time|±|Range'

echo
echo "== callers, warm"
hyperfine --warmup 2 --runs "$runs" \
  "$ety callers tokenize" 2>&1 | grep -E 'Time|±|Range'

echo
echo "== impact, warm"
hyperfine --warmup 2 --runs "$runs" \
  "$ety impact tokenize" 2>&1 | grep -E 'Time|±|Range'

echo
echo "== log, whole history"
hyperfine --warmup 2 --runs "$runs" \
  "$ety log" 2>&1 | grep -E 'Time|±|Range'

echo
echo "== disk"
printf 'working tree   %s\n' "$(du -sh --exclude=.etymon . | cut -f1)"
printf '.etymon        %s\n' "$(du -sh .etymon | cut -f1)"
printf '  objects      %s\n' "$(du -sh .etymon/objects 2>/dev/null | cut -f1)"
printf '  log          %s\n' "$(du -sh .etymon/log 2>/dev/null | cut -f1)"
printf '  semantic     %s\n' "$(du -sh "$cache" 2>/dev/null | cut -f1)"
