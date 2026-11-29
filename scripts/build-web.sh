#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-/Users/harrison/Documents/code/schemati/flow/client/public/studio/pkg}"

cd "$ROOT_DIR"

echo "==> Building flow-studio for wasm32-unknown-unknown (wasm-release: opt-level=z, LTO, strip, panic=abort)..."
cargo build --profile wasm-release --target wasm32-unknown-unknown -p flow-studio --lib

WASM_IN="$ROOT_DIR/target/wasm32-unknown-unknown/wasm-release/flow_studio.wasm"
mkdir -p "$OUT_DIR"

echo "==> Running wasm-bindgen -> $OUT_DIR"
wasm-bindgen \
  --target web \
  --out-dir "$OUT_DIR" \
  "$WASM_IN"

WASM_OUT="$OUT_DIR/flow_studio_bg.wasm"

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

ls -lh "$OUT_DIR/flow_studio.js" "$WASM_OUT"
GZ_BYTES=$(gzip -c "$WASM_OUT" | wc -c | tr -d ' ')
printf "==> Gzipped WASM: %.2f MiB (%s bytes)\n" "$(awk "BEGIN{print $GZ_BYTES/1048576}")" "$GZ_BYTES"
echo "==> Done! WASM bundle ready in $OUT_DIR"
