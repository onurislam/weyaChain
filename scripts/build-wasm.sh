#!/bin/sh
# Rebuilds web/weya-core.wasm from src/. With --check it only compares: exit code 1 if the
# committed file is not what the sources give. Needs Docker.
set -eu
cd "$(dirname "$0")/.."
out=target/wasm-out
docker build --quiet --file wasm.Dockerfile --output "type=local,dest=$out" . >/dev/null
if [ "${1:-}" = "--check" ]; then
  cmp "$out/weya-core.wasm" web/weya-core.wasm && echo "web/weya-core.wasm matches the sources"
else
  cp "$out/weya-core.wasm" web/weya-core.wasm
  echo "web/weya-core.wasm: $(wc -c < web/weya-core.wasm) bytes"
fi
