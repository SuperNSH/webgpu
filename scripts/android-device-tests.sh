#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

bin="$ANDROID_NDK_LATEST_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CC_x86_64_linux_android="$bin/x86_64-linux-android29-clang"
export CXX_x86_64_linux_android="$bin/x86_64-linux-android29-clang++"
export AR_x86_64_linux_android="$bin/llvm-ar"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$bin/x86_64-linux-android29-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_RUNNER="$PWD/scripts/adb-runner.sh"
export NSH_WEBGPU_TEST_ROOT=/data/local/tmp/nsh-webgpu

adb shell mkdir -p "$NSH_WEBGPU_TEST_ROOT/examples/tsx-app"
adb push examples/tsx-app/snapshots "$NSH_WEBGPU_TEST_ROOT/examples/tsx-app/" > /dev/null
cargo test -p nsh-webgpu --target x86_64-linux-android --all-features \
  --lib --test commands --test resources --test native --no-fail-fast
