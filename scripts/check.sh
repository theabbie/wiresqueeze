#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --target wasm32-wasip2 --locked -- -D warnings
cargo test --workspace --locked
npm run test:wasm
cargo package -p wiresqueeze --locked --allow-dirty

