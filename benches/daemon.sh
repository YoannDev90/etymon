#!/usr/bin/env bash
# What a commit costs when many agents write at once, through etyemond.
#
# Usage: benches/daemon.sh
#   ETY      binary to measure (default: ./target/release/etymon)
#   AGENTS   agents writing at the same time (default: 8)
#   COMMITS  commits each agent makes (default: 20)
#   FILES    files in the repository (default: 50)
#   DAEMON   1 to write through etyemond, 0 to let each client append (default: 1)
set -euo pipefail

ety=$(realpath "${ETY:-./target/release/etymon}")
agents=${AGENTS:-8}
commits=${COMMITS:-20}
files=${FILES:-50}
daemon=${DAEMON:-1}

work=$(mktemp -d)
trap 'kill "${daemon_pid:-}" 2>/dev/null || true; "$ety" daemon --stop >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

repo="$work/repo"
mkdir -p "$repo/src"
cd "$repo"
export ETYMON_NO_DAEMON=1
"$ety" init >/dev/null

for index in $(seq 1 "$files"); do
  {
    printf 'pub fn helper_%s(input: usize) -> usize {\n' "$index"
    printf '    input + %s\n' "$index"
    printf '}\n\n'
    printf 'pub fn caller_%s(input: usize) -> usize {\n' "$index"
    printf '    helper_%s(input) * 2\n' "$index"
    printf '}\n'
  } > "src/module_$index.rs"
done
"$ety" commit -m "base" >/dev/null

if [ "$daemon" = 1 ]; then
  unset ETYMON_NO_DAEMON
  "$ety" daemon >/dev/null 2>&1 &
  daemon_pid=$!
  socket="$repo/.etymon/etyemond.sock"
  for _ in $(seq 1 300); do
    [ -S "$socket" ] && break
    sleep 0.01
  done
fi

# One branch and one workspace per agent, outside the repository.
for index in $(seq 1 "$agents"); do
  "$ety" branch "agent-$index" >/dev/null
  "$ety" checkout "agent-$index" "$work/agent-$index" >/dev/null
done

latencies="$work/latencies"
mkdir -p "$latencies"

start=${EPOCHREALTIME/./}
pids=()
for index in $(seq 1 "$agents"); do
  (
    cd "$work/agent-$index"
    for round in $(seq 1 "$commits"); do
      printf '\npub fn added_%s_%s() -> usize {\n    %s\n}\n' "$index" "$round" "$round" \
        >> "src/module_$index.rs"
      start=${EPOCHREALTIME/./}
      "$ety" commit -m "agent $index round $round" >/dev/null
      end=${EPOCHREALTIME/./}
      echo $((end - start)) >> "$latencies/$index"
    done
  ) &
  pids+=($!)
done

# Not `wait`: the daemon is a background job too, and it never exits.
for pid in "${pids[@]}"; do
  wait "$pid"
done
end=${EPOCHREALTIME/./}
wall=$((end - start))

total=$((agents * commits))
all="$work/all"
cat "$latencies"/* | sort -n > "$all"

p50=$(awk '{v[NR]=$1} END{print v[int((NR+1)*0.5)]}' "$all")
p95=$(awk '{v[NR]=$1} END{print v[int((NR+1)*0.95)]}' "$all")
p99=$(awk '{v[NR]=$1} END{print v[int((NR+1)*0.99)]}' "$all")

log_bytes=$(du -sb "$repo/.etymon/log" 2>/dev/null | cut -f1)

# A throughput number on a log that no longer replays would be a lie.
if "$ety" log >/dev/null 2>&1; then
  replay=ok
else
  replay=BROKEN
fi

printf 'agents %s  commits %s  files %s  daemon %s\n' "$agents" "$commits" "$files" "$daemon"
printf 'wall        %s s\n' "$(awk -v us="$wall" 'BEGIN{printf "%.2f", us/1e6}')"
printf 'commits/s   %s\n' "$(awk -v n="$total" -v us="$wall" 'BEGIN{printf "%.1f", n/(us/1e6)}')"
printf 'commit p50  %s ms\n' "$(awk -v us="$p50" 'BEGIN{printf "%.1f", us/1e3}')"
printf 'commit p95  %s ms\n' "$(awk -v us="$p95" 'BEGIN{printf "%.1f", us/1e3}')"
printf 'commit p99  %s ms\n' "$(awk -v us="$p99" 'BEGIN{printf "%.1f", us/1e3}')"
printf 'replay      %s\n' "$replay"
printf 'log         %s bytes for %s commits (%s per commit)\n' \
  "$log_bytes" "$total" "$(awk -v b="$log_bytes" -v n="$total" 'BEGIN{printf "%.0f", b/n}')"
