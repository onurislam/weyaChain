#!/bin/sh
# Rebuilds the WebAssembly modules of the wallet and the miner from src/. With --check it only
# compares: exit code 1 if a committed file is not what the sources give. Needs Docker.
set -eu
cd "$(dirname "$0")/.."
out=target/wasm-out
docker build --quiet --file wasm.Dockerfile --output "type=local,dest=$out" . >/dev/null
for file in wallet/weya-core.wasm miner/weya-search.wasm; do
  if [ "${1:-}" = "--check" ]; then
    cmp "$out/$file" "apps/$file"
    echo "apps/$file matches the sources"
  else
    cp "$out/$file" "apps/$file"
    echo "apps/$file: $(wc -c < "apps/$file") bytes"
  fi
done
