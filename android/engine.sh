#!/bin/sh
# Build the Rust engine for the app. Needs cargo and the Android NDK.
#   engine.sh [arm64-v8a|armeabi-v7a|x86_64]...
set -eu
cd "$(dirname "$0")"
ndk=${ANDROID_NDK_HOME:-${ANDROID_NDK_LATEST_HOME:?set ANDROID_NDK_HOME}}
bin=$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin
[ $# -gt 0 ] || set -- arm64-v8a armeabi-v7a
for abi; do
	case $abi in
	arm64-v8a) target=aarch64-linux-android clang=aarch64-linux-android29-clang ;;
	armeabi-v7a) target=armv7-linux-androideabi clang=armv7a-linux-androideabi29-clang ;;
	x86_64) target=x86_64-linux-android clang=x86_64-linux-android29-clang ;;
	*) echo "unknown: $abi" >&2; exit 1 ;;
	esac
	name=$(echo "$target" | tr a-z- A-Z_)
	export "CARGO_TARGET_${name}_LINKER=$bin/$clang"
	export "CC_$(echo "$target" | tr - _)=$bin/$clang" "AR_$(echo "$target" | tr - _)=$bin/llvm-ar"
	# phones with 16 kB memory pages need this
	export "CARGO_TARGET_${name}_RUSTFLAGS=-Clink-arg=-Wl,-z,max-page-size=16384"
	(cd ../phone && cargo build --release --locked --lib --target "$target")
	mkdir -p "src/main/jniLibs/$abi"
	cp "${CARGO_TARGET_DIR:-../phone/target}/$target/release/libtoren_phone.so" "src/main/jniLibs/$abi/"
done
