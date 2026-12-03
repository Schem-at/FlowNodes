#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$ROOT_DIR/target/wasm32-wasip1/dist}"

cd "$ROOT_DIR"

echo "==> Building flow-engine for wasm32-wasip1 (wasm-release, no rayon/CLI, FFI enabled)..."
cargo build \
  --profile wasm-release \
  --target wasm32-wasip1 \
  -p flow-engine \
  --no-default-features \
  --features ffi \
  --lib

WASM_IN="$ROOT_DIR/target/wasm32-wasip1/wasm-release/flow_engine.wasm"
mkdir -p "$OUT_DIR"
WASM_OUT="$OUT_DIR/flow_engine.wasm"
cp "$WASM_IN" "$WASM_OUT"

if command -v wasm-opt >/dev/null 2>&1; then
  echo "==> Optimizing WASM with wasm-opt -Oz..."
  wasm-opt -Oz \
    --enable-bulk-memory \
    --enable-nontrapping-float-to-int \
    --enable-sign-ext \
    --enable-mutable-globals \
    --enable-reference-types \
    --enable-multivalue \
    --strip-debug \
    --strip-producers \
    --vacuum \
    --dce \
    "$WASM_OUT" -o "$WASM_OUT.opt"
  mv "$WASM_OUT.opt" "$WASM_OUT"
fi

ls -lh "$WASM_OUT"
GZ_BYTES=$(gzip -c "$WASM_OUT" | wc -c | tr -d ' ')
printf "==> Gzipped WASI WASM: %.2f MiB (%s bytes)\n" "$(awk "BEGIN{print $GZ_BYTES/1048576}")" "$GZ_BYTES"
echo "==> Done! flow_engine.wasm ready at $WASM_OUT"
