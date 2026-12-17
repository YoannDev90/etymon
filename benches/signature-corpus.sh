#!/usr/bin/env bash
# Prints the hand-labelled signature corpus and its classification.
# The corpus is in crates/etymon-semantic/tests/signatures_corpus.rs.
set -euo pipefail

cargo test -p etymon-semantic --test signatures_corpus -- --nocapture
