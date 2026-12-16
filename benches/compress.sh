#!/usr/bin/env bash
# Compares object stores on the same generated tree: format 1 raw, format 2
# compressed, and format 3 with and without a trained dictionary.
#
#   benches/compress.sh
#   MODULES=500 COMMITS=40 benches/compress.sh
#   ETY=target/release/etymon benches/compress.sh
set -euo pipefail
export ETYMON_NO_DAEMON=1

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
  sed -i 's/^etymon: 3\$/etymon: $format/' .etymon/repo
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

dictionary_bytes() {
  find "$1/.etymon/dicts" -name '*.dict' -type f -printf '%s\n' 2>/dev/null | awk '{ total += $1 } END { print total + 0 }'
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

mkdir -p "$root/v1" "$root/v2" "$root/v3" "$root/v3d"
wrapper "$root/v1.sh" 1
wrapper "$root/v2.sh" 2
wrapper "$root/v3.sh" 3
wrapper "$root/v3d.sh" 3
ETY="$root/v1.sh" benches/generate.sh "$root/v1" "$modules" "$commits"
ETY="$root/v2.sh" benches/generate.sh "$root/v2" "$modules" "$commits"
ETY="$root/v3.sh" benches/generate.sh "$root/v3" "$modules" "$commits"
TRAIN_DICTIONARY=1 ETY="$root/v3d.sh" benches/generate.sh "$root/v3d" "$modules" "$commits"

printf 'format     objects  object_bytes  dictionary_bytes  total_bytes\n'
printf '1 raw      %s  %s  0  %s\n' "$(object_count "$root/v1")" "$(object_bytes "$root/v1")" "$(object_bytes "$root/v1")"
printf '2 zstd     %s  %s  0  %s\n' "$(object_count "$root/v2")" "$(object_bytes "$root/v2")" "$(object_bytes "$root/v2")"
printf '3 zstd     %s  %s  0  %s\n' "$(object_count "$root/v3")" "$(object_bytes "$root/v3")" "$(object_bytes "$root/v3")"
printf '3 dict     %s  %s  %s  %s\n' "$(object_count "$root/v3d")" "$(object_bytes "$root/v3d")" "$(dictionary_bytes "$root/v3d")" "$(( $(object_bytes "$root/v3d") + $(dictionary_bytes "$root/v3d") ))"
time_command "fsck format 1" "$root/v1" "$root/v1.sh" fsck
time_command "fsck format 2" "$root/v2" "$root/v2.sh" fsck
time_command "fsck format 3" "$root/v3" "$root/v3.sh" fsck
time_command "fsck format 3 + dict" "$root/v3d" "$root/v3d.sh" fsck
