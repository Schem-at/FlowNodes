#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-/Users/harrison/Documents/code/schemati/flow/client/public/studio/pkg}"

cd "$ROOT_DIR"

echo "==> Building flow-studio for wasm32-unknown-unknown (release)..."
cargo build --release --target wasm32-unknown-unknown -p flow-studio --lib

WASM_IN="$ROOT_DIR/target/wasm32-unknown-unknown/release/flow_studio.wasm"
mkdir -p "$OUT_DIR"

echo "==> Running wasm-bindgen -> $OUT_DIR"
wasm-bindgen \
  --target web \
  --out-dir "$OUT_DIR" \
  "$WASM_IN"

WASM_OUT="$OUT_DIR/flow_studio_bg.wasm"

if command -v wasm-opt >/dev/null 2>&1; then
  echo "==> Optimizing WASM with wasm-opt -O2..."
  wasm-opt -O2 \
    --enable-bulk-memory \
    --enable-nontrapping-float-to-int \
    --enable-sign-ext \
    --enable-mutable-globals \
    --enable-reference-types \
    "$WASM_OUT" -o "$WASM_OUT.opt"
  mv "$WASM_OUT.opt" "$WASM_OUT"
fi

ls -lh "$OUT_DIR/flow_studio.js" "$WASM_OUT"
echo "==> Done! WASM bundle ready in $OUT_DIR"
