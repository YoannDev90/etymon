#!/usr/bin/env bash
# Compares FastCDC windows on the same large-file edit workload.
#
# The parameters are a measurement-only feature of etymon-odb. A release binary
# without `--features chunk-params` always uses the format constants in
# `crates/etymon-odb/src/chunking.rs`.
#
#   benches/chunk-params.sh
#   FILES=32 MIB=8 benches/chunk-params.sh
#   BUILD=0 ETY=target/release/etymon benches/chunk-params.sh
set -euo pipefail

cd "$(dirname "$0")/.."
ety=${ETY:-${CARGO_TARGET_DIR:-target}/release/etymon}
files=${FILES:-4}
mib=${MIB:-4}
rounds=${ROUNDS:-3}

if [ "${BUILD:-1}" = 1 ]; then
  cargo build --release -p etymon-cli --features chunk-params
fi

# min average max, in bytes. The maximum stays at the format limit (1 MiB).
profiles=(
  "32 KiB min, 128 KiB average, 512 KiB max:32768:131072:524288"
  "64 KiB min, 256 KiB average, 1 MiB max (current):65536:262144:1048576"
  "128 KiB min, 512 KiB average, 1 MiB max:131072:524288:1048576"
  "256 KiB min, 1 MiB average, 1 MiB max:262144:1048576:1048576"
)

for profile in "${profiles[@]}"; do
  label=${profile%%:*}
  rest=${profile#*:}
  min=${rest%%:*}
  rest=${rest#*:}
  average=${rest%%:*}
  max=${rest##*:}
  printf '\n### %s\n' "$label"
  ETY="$ety" \
    FILES="$files" \
    MIB="$mib" \
    ROUNDS="$rounds" \
    ETYMON_CHUNK_MIN="$min" \
    ETYMON_CHUNK_AVG="$average" \
    ETYMON_CHUNK_MAX="$max" \
    benches/chunk.sh
done
