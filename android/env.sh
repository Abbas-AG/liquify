# Source me: environment for cross-compiling Liquify for Android (arm64-v8a).
#
# Toolchain (all under ~/Android, nothing system-wide; remove with `rm -rf ~/Android`):
#   Sdk/ndk/30.0.16248370      NDK r30
#   Sdk/build-tools/37.0.0     aapt2, d8, zipalign, apksigner
#   Sdk/platforms/android-36   android.jar
#   rustup/                    Rust 1.100.0 + aarch64-linux-android std (isolated: the
#                              system Rust is the Arch package and has no Android target)

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_SDK_ROOT="$ANDROID_HOME"
export ANDROID_NDK_ROOT="${ANDROID_NDK_ROOT:-$ANDROID_HOME/ndk/30.0.16248370}"
export ANDROID_NDK_HOME="$ANDROID_NDK_ROOT"
export JAVA_HOME="${JAVA_HOME:-/usr/lib/jvm/default}"

export LIQUIFY_ANDROID_API=26
export LIQUIFY_BUILD_TOOLS="$ANDROID_HOME/build-tools/37.0.0"
export LIQUIFY_ANDROID_JAR="$ANDROID_HOME/platforms/android-36/android.jar"

export RUSTUP_HOME="${LIQUIFY_RUSTUP_HOME:-$HOME/Android/rustup}"
export PATH="$RUSTUP_HOME/toolchains/1.100.0-x86_64-unknown-linux-gnu/bin:$PATH"

_tc="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$_tc/aarch64-linux-android$LIQUIFY_ANDROID_API-clang"
export CC_aarch64_linux_android="$_tc/aarch64-linux-android$LIQUIFY_ANDROID_API-clang"
export CXX_aarch64_linux_android="$_tc/aarch64-linux-android$LIQUIFY_ANDROID_API-clang++"
export AR_aarch64_linux_android="$_tc/llvm-ar"
export RANLIB_aarch64_linux_android="$_tc/llvm-ranlib"
# 16 KB pages (Android 15+ devices may use them): align the native library's segments.
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,--pack-dyn-relocs=android"
unset _tc
