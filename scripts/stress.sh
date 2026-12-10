#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export STRESS_OUTPUT="${STRESS_OUTPUT:-target/stress}"
cargo test --release --locked --test stress -- --ignored --nocapture
cargo test --release --locked --test recursion -- --nocapture
cargo test --release --locked --test regex -- --nocapture
# Rebuild from current sources rather than trusting stale generated bindings.
npm run build:wasm
npm run bindings
node scripts/stress-wasm.mjs
node scripts/recursion-wasm.mjs
node scripts/regex-wasm.mjs
