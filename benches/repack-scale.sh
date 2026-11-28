#!/usr/bin/env bash
# Measures rewriting a raw v1 store into format 3 with large chunked blobs.
#
#   benches/repack-scale.sh
#   FILES=64 MIB=4 benches/repack-scale.sh
#   ETY=target/release/etymon benches/repack-scale.sh
set -euo pipefail

files=${FILES:-32}
mib=${MIB:-2}
ety=${ETY:-target/release/etymon}
ety=$(realpath "$ety")
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT

cat >"$root/v1.sh" <<WRAPPER
#!/bin/sh
set -e
if [ "\$1" = "init" ]; then
  "$ety" "\$@"
  sed -i 's/^etymon: 3\$/etymon: 1/' .etymon/repo
  exit 0
fi
exec "$ety" "\$@"
WRAPPER
chmod +x "$root/v1.sh"

python3 - "$root" "$files" "$mib" <<'PY'
import pathlib
import random
import sys

root = pathlib.Path(sys.argv[1])
files = int(sys.argv[2])
mib = int(sys.argv[3])
rng = random.Random(0xE7)
for index in range(files):
    data = bytearray()
    for block in range(mib * 16):
        prefix = f"large object {index} block {block}\n".encode()
        data.extend(prefix)
        data.extend(rng.randbytes(64 * 1024 - len(prefix)))
    (root / f"large-{index:03}.bin").write_bytes(bytes(data))
PY

export ETYMON_NO_DAEMON=1
(
  cd "$root"
  "$root/v1.sh" init >/dev/null
  "$root/v1.sh" commit -m "raw store" >/dev/null
)

object_bytes() {
  find "$root/.etymon/objects" -type f -printf '%s\n' | awk '{ total += $1 } END { print total + 0 }'
}

object_count() {
  find "$root/.etymon/objects" -type f | wc -l | tr -d ' '
}

before_bytes=$(object_bytes)
before_count=$(object_count)
start=$(date +%s%N)
(cd "$root" && "$root/v1.sh" repack >/dev/null) &
pid=$!
max_rss=0
while kill -0 "$pid" 2>/dev/null; do
  rss=$(awk '/^VmHWM:/ { print $2 }' "/proc/$pid/status" 2>/dev/null || true)
  if [ -n "$rss" ] && [ "$rss" -gt "$max_rss" ]; then
    max_rss=$rss
  fi
  sleep 0.02
done
wait "$pid"
end=$(date +%s%N)
elapsed=$(( (end - start) / 1000000 ))
after_bytes=$(object_bytes)
after_count=$(object_count)
header=$(sed -n 's/^etymon: //p' "$root/.etymon/repo")
printf 'files=%s mib=%s header=%s objects=%s->%s bytes=%s->%s repack_ms=%s max_rss_kib=%s\n' \
  "$files" "$mib" "$header" "$before_count" "$after_count" "$before_bytes" "$after_bytes" "$elapsed" "$max_rss"
