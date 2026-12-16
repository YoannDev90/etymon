#!/usr/bin/env bash
# Measures what content-defined chunking saves when large files change between
# commits. The default creates four 4 MiB files and edits 4 KiB in every file
# at two offsets once. FILES, MIB and ROUNDS scale the same shape.
#
#   benches/chunk.sh
#   FILES=32 MIB=8 ROUNDS=3 ETY=target/release/etymon benches/chunk.sh
set -euo pipefail
export ETYMON_NO_DAEMON=1

ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT

files=${FILES:-4}
mib=${MIB:-4}
rounds=${ROUNDS:-3}
for value in "$files" "$mib" "$rounds"; do
  case $value in
    '' | *[!0-9]*) echo "FILES, MIB and ROUNDS must be positive integers" >&2; exit 2 ;;
  esac
done
[ "$files" -gt 0 ] && [ "$mib" -gt 0 ] && [ "$rounds" -gt 0 ] || {
  echo "FILES, MIB and ROUNDS must be positive integers" >&2
  exit 2
}
printf 'workload: %s files, %s MiB each, %s rounds\n' "$files" "$mib" "$rounds"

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
  python3 - "$directory" "$round" "$files" "$mib" <<'PY'
import os
import random
import sys

directory = sys.argv[1]
round_number = int(sys.argv[2])
files = int(sys.argv[3])
size = int(sys.argv[4]) * 1024 * 1024

def block(seed, length):
    return random.Random(seed).randbytes(length)

for number in range(files):
    path = os.path.join(directory, f"large-{number}.bin")
    data = bytearray(block(0x9e37_79b9_7f4a_7c15 + number, size))
    if round_number:
        for offset in (size // 4, (3 * size) // 4):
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
  round=0
  while [ "$round" -lt "$rounds" ]; do
    write_round "$directory" "$round"
    (cd "$directory" && "$wrapper" commit -m "round $round" >/dev/null)
    round=$((round + 1))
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
