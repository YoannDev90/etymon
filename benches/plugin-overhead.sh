#!/bin/sh
# What one plugin call costs, by request size.
#
# Shape: one guest that answers a fixed 107-byte body and ignores the request, so
# every microsecond measured is the host's: JSON encode, a copy into guest memory,
# the call, and the decode of the answer. Each row is the median of ROUNDS calls
# after a warm-up of the same length; the load and instantiate time is measured
# once, before the loop.
#
# Usage: benches/plugin-overhead.sh [rounds]
set -eu
cd "$(dirname "$0")/.."
rounds=${1:-3000}
cargo build --release --example probe -p etymon-plugin >/dev/null
exec ./target/release/examples/probe "$rounds"
