#!/usr/bin/env bash
# Builds Glide Remote's link for the web app, and a Node copy for the tests.
# usage: build.sh [OUT_DIR]   (default: site/remote/pkg)
# Needs: rustup target wasm32-unknown-unknown, clang (for ring), and wasm-bindgen-cli at the
# version in Cargo.lock: cargo install wasm-bindgen-cli --version <it>
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:-$root/site/remote/pkg}
cd "$root"
want=$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/[^0-9.]/,""); print}' Cargo.lock)
have=$(wasm-bindgen --version 2>/dev/null | awk '{print $2}')
[ "$have" = "$want" ] || { echo "Need wasm-bindgen-cli $want (found ${have:-none}): cargo install wasm-bindgen-cli --version $want" >&2; exit 1; }
rustup target list --installed | grep -qx wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown
cargo build --release -p glide-web --target wasm32-unknown-unknown
wasm=target/wasm32-unknown-unknown/release/glide_web.wasm
wasm-bindgen --target web --no-typescript --out-dir "$out" "$wasm"
wasm-bindgen --target nodejs --no-typescript --out-dir target/glide-web-node "$wasm"
# The repo's package.json says "module"; this output is CommonJS.
echo '{"type": "commonjs"}' > target/glide-web-node/package.json
echo "✓ $out"
