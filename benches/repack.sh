#!/usr/bin/env bash
# Measures `etymon repack`: a format-1 raw store rewritten as format 3, and a
# format-3 store recompressed after a dictionary is trained on its objects.
#
#   benches/repack.sh
#   MODULES=500 COMMITS=40 benches/repack.sh
set -euo pipefail
export ETYMON_NO_DAEMON=1

modules=${MODULES:-204}
commits=${COMMITS:-20}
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

mkdir -p "$root/v1" "$root/v3"
wrapper "$root/v1.sh" 1
wrapper "$root/v3.sh" 3
ETY="$root/v1.sh" benches/generate.sh "$root/v1" "$modules" "$commits"
ETY="$root/v3.sh" benches/generate.sh "$root/v3" "$modules" "$commits"

before_v1=$(object_bytes "$root/v1")
(cd "$root/v1" && "$root/v1.sh" repack >/dev/null)
after_v1=$(object_bytes "$root/v1")

before_dict=$(object_bytes "$root/v3")
(cd "$root/v3" && "$root/v3.sh" dictionary --train >/dev/null)
(cd "$root/v3" && "$root/v3.sh" repack >/dev/null)
after_dict=$(object_bytes "$root/v3")

printf 'case                 objects  before_bytes  after_bytes  dictionary_bytes\n'
printf '1 raw -> 3           %s  %s  %s  0\n' "$(object_count "$root/v1")" "$before_v1" "$after_v1"
printf '3 train then repack  %s  %s  %s  %s\n' "$(object_count "$root/v3")" "$before_dict" "$after_dict" "$(dictionary_bytes "$root/v3")"

for name in v1 v3; do
  (cd "$root/$name" && "$root/$name.sh" fsck >/dev/null)
done
