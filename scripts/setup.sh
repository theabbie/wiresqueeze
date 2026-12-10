#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
command -v rustup >/dev/null
command -v npm >/dev/null
# rustup installs the exact toolchain, components and target from the TOML file.
rustup toolchain install
rustup show
npm ci

