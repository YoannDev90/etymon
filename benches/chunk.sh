#!/usr/bin/env bash
# Measures what content-defined chunking saves when large files change between
# commits. Every run creates the same four 4 MiB files and edits 4 KiB in two of
# them twice.
#
#   benches/chunk.sh
#   ETY=target/release/etymon benches/chunk.sh
set -euo pipefail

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

write_round() {
  local directory=$1 round=$2
  python3 - "$directory" "$round" <<'PY'
import os
import sys

directory = sys.argv[1]
round_number = int(sys.argv[2])
size = 4 * 1024 * 1024
state = 0x1234_5678_9abc_def0

def block(seed, length):
    global state
    state = seed
    out = bytearray(length)
    for index in range(length):
        state ^= (state << 13) & 0xFFFF_FFFF_FFFF_FFFF
        state ^= state >> 7
        state ^= (state << 17) & 0xFFFF_FFFF_FFFF_FFFF
        out[index] = state & 0xFF
    return bytes(out)

for number in range(4):
    path = os.path.join(directory, f"large-{number}.bin")
    data = bytearray(block(0x9e37_79b9_7f4a_7c15 + number, size))
    if round_number:
        for offset in (1 << 20, 3 << 20):
            start = offset + number * 512
            data[start:start + 4096] = block(0xabc + number + round_number, 4096)
    with open(path, "wb") as file:
        file.write(data)
PY
}

build() {
  local directory=$1 wrapper=$2
  mkdir -p "$directory"
  (cd "$directory" && "$wrapper" init >/dev/null)
  for round in 0 1 2; do
    write_round "$directory" "$round"
    (cd "$directory" && "$wrapper" commit -m "round $round" >/dev/null)
  done
}

mkdir -p "$root/v2" "$root/v3"
wrapper "$root/v2.sh" 2
wrapper "$root/v3.sh" 3
build "$root/v2" "$root/v2.sh"
build "$root/v3" "$root/v3.sh"

printf 'format  objects  bytes\n'
printf '2 zstd  %s  %s\n' "$(object_count "$root/v2")" "$(object_bytes "$root/v2")"
printf '3 chunk %s  %s\n' "$(object_count "$root/v3")" "$(object_bytes "$root/v3")"

for round in v2 v3; do
  start=$(date +%s%N)
  (cd "$root/$round" && "$root/$round.sh" fsck >/dev/null)
  end=$(date +%s%N)
  printf 'fsck %s  %s ms\n' "$round" "$(( (end - start) / 1000000 ))"
done
