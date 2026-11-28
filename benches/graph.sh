#!/usr/bin/env bash
# Measures commit-graph construction and merge-base against a fresh object walk.
#
# Usage: benches/graph.sh
#   COMMITS  commits in the synthetic linear history (default: 10000)
#   RUNS     queries after the graph is built (default: 20)
set -euo pipefail

commits=${COMMITS:-10000}
runs=${RUNS:-20}

cargo run --release -q -p etymon-repo --example graph_bench -- "$commits" "$runs"
