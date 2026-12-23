#!/bin/sh
# Build the Rust engine for the app. Needs cargo and Xcode.
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH" IPHONEOS_DEPLOYMENT_TARGET=17.0
case ${1:-iphonesimulator} in
iphoneos) target=aarch64-apple-ios out=device ;;
*) target=aarch64-apple-ios-sim out=simulator ;;
esac
# Xcode sets the SDK of the phone, which would also be used for build scripts
unset SDKROOT
(cd ../phone && cargo build --release --locked --lib --target "$target")
mkdir -p "lib/$out"
cp "../phone/target/$target/release/libtoren_phone.a" "lib/$out/"
