#!/usr/bin/env bash
# Compares the object store of a format-1 (raw) and a format-2 (compressed)
# repository on the same generated tree.
#
#   benches/compress.sh
#   MODULES=500 COMMITS=40 benches/compress.sh
#   ETY=target/release/etymon benches/compress.sh
set -euo pipefail

modules=${MODULES:-204}
commits=${COMMITS:-20}
runs=${RUNS:-5}
ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT

wrapper() {
  local path=$1 format=$2
  cat >"$path" <<WRAPPER
#!/bin/sh
set -e
if [ "\$1" = "init" ]; then
  "$ety" "\$@"
  [ "$format" = "1" ] && sed -i 's/^etymon: 2\$/etymon: 1/' .etymon/repo
  exit 0
fi
exec "$ety" "\$@"
WRAPPER
  chmod +x "$path"
}

object_bytes() {
  find "$1/.etymon/objects" -type f -printf '%s\n' | awk '{ total += $1 } END { print total + 0 }'
}

object_count() {
  find "$1/.etymon/objects" -type f | wc -l | tr -d ' '
}

time_command() {
  local label=$1 directory=$2
  shift 2
  local total=0 start end
  for _ in $(seq 1 "$runs"); do
    start=$(date +%s%N)
    (cd "$directory" && "$@") >/dev/null
    end=$(date +%s%N)
    total=$(( total + (end - start) / 1000000 ))
  done
  awk -v label="$label" -v total="$total" -v runs="$runs" \
    'BEGIN { printf "%-22s %.1f ms\n", label, total / runs }'
}

mkdir -p "$root/v1" "$root/v2"
wrapper "$root/v1.sh" 1
wrapper "$root/v2.sh" 2
ETY="$root/v1.sh" benches/generate.sh "$root/v1" "$modules" "$commits"
ETY="$root/v2.sh" benches/generate.sh "$root/v2" "$modules" "$commits"

printf 'format  objects  bytes\n'
printf '1       %s  %s\n' "$(object_count "$root/v1")" "$(object_bytes "$root/v1")"
printf '2       %s  %s\n' "$(object_count "$root/v2")" "$(object_bytes "$root/v2")"
time_command "fsck format 1" "$root/v1" "$root/v1.sh" fsck
time_command "fsck format 2" "$root/v2" "$root/v2.sh" fsck
