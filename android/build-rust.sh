#!/usr/bin/env bash
# Builds Glide's Rust core for Android and generates its Kotlin bindings.
# usage: build-rust.sh OUT_DIR ABI...     (ABIs: arm64-v8a x86_64)
set -euo pipefail
out=$1; shift
root=$(cd "$(dirname "$0")/.." && pwd)
sdk=${ANDROID_HOME:-$HOME/Android/Sdk}
ndk=${ANDROID_NDK_HOME:-$(ls -d "$sdk"/ndk/27.* 2>/dev/null | sort -V | tail -1)}
[ -d "$ndk" ] || { echo "Android NDK 27 not found. Install it from Android Studio's SDK Manager." >&2; exit 1; }
bin=$(echo "$ndk"/toolchains/llvm/prebuilt/*/bin)
cd "$root"
for abi in "$@"; do
  case $abi in
    arm64-v8a) t=aarch64-linux-android ;;
    x86_64) t=x86_64-linux-android ;;
    *) echo "unknown ABI $abi" >&2; exit 1 ;;
  esac
  rustup target list --installed | grep -qx "$t" || rustup target add "$t"
  u=${t//-/_}; U=${u^^}
  export "CC_$u=$bin/${t}31-clang" "AR_$u=$bin/llvm-ar" "CARGO_TARGET_${U}_LINKER=$bin/${t}31-clang"
  # 16 KB pages: needed by newer phones.
  export "CARGO_TARGET_${U}_RUSTFLAGS=-Clink-arg=-Wl,-z,max-page-size=16384"
  cargo build --release -p glide-mobile --lib --target "$t"
  mkdir -p "$out/jniLibs/$abi"
  "$bin/llvm-strip" -o "$out/jniLibs/$abi/libglide_mobile.so" "target/$t/release/libglide_mobile.so"
done
cargo build -q -p glide-mobile --lib
cargo run -q -p glide-mobile --features bindgen --bin uniffi-bindgen -- \
  generate --library target/debug/libglide_mobile.so --language kotlin --no-format --out-dir "$out/kotlin"
