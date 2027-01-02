#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
cp ../playground/web/lux_playground.wasm ./src/lux_playground.wasm
echo "OK: lux_playground.wasm sincronizado ($(wc -c < ./src/lux_playground.wasm) bytes)"
