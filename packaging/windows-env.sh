# Source this to build Liquify for Windows from Linux: needs a Rust toolchain with the
# x86_64-pc-windows-gnullvm target (rustup) and llvm-mingw (github.com/mstorsjo/llvm-mingw)
# in $LLVM_MINGW, and Inter (android/fetch-fonts.sh). Nothing of Microsoft's is needed.
: "${LLVM_MINGW:?set LLVM_MINGW to an unpacked llvm-mingw}"
export PATH="$LLVM_MINGW/bin:$PATH"
export CARGO_BUILD_TARGET=x86_64-pc-windows-gnullvm
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=x86_64-w64-mingw32-clang
export CC_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang
export CXX_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang++
export AR_x86_64_pc_windows_gnullvm=llvm-ar
# The C++ and unwinding runtimes go into liquify.exe: one file, nothing beside it. Equal
# functions are kept once, as Rust does with Microsoft's linker (0 MB smaller).
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS="-C target-feature=+crt-static -C link-arg=-Wl,--icf=all"
export AWS_LC_SYS_PREBUILT_NASM=1
