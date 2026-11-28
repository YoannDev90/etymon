#!/usr/bin/env bash
# Prints precision, recall and classification for the hand-labelled move/rename
# corpus. The corpus is in crates/etymon-semantic/tests/corpus.rs.
set -euo pipefail

cargo test -p etymon-semantic --test corpus -- --nocapture
