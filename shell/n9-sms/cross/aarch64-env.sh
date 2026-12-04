# b.sh подхватывает этот файл только для режима arm.
# Bundled sqlite (libsqlite3-sys) собирает C через cc-rs. Без этого
# cc-rs ищет aarch64-linux-gnu-gcc, которого на ПК нет: тулчейн — clang.
# Хостовые cargo test этот файл не читают.
SYSROOT="${HOME}/n9os-build/armroot"
FLAGS="--target=aarch64-unknown-linux-gnu --sysroot=${SYSROOT}"
export CC=clang
export CXX=clang++
export AR=llvm-ar
export CFLAGS="${FLAGS}"
export CXXFLAGS="${FLAGS}"
export TARGET_CC=clang
export TARGET_CXX=clang++
export TARGET_AR=llvm-ar
export TARGET_CFLAGS="${FLAGS}"
export TARGET_CXXFLAGS="${FLAGS}"
export CC_aarch64_unknown_linux_gnu=clang
export CXX_aarch64_unknown_linux_gnu=clang++
export AR_aarch64_unknown_linux_gnu=llvm-ar
export CFLAGS_aarch64_unknown_linux_gnu="${FLAGS}"
export CXXFLAGS_aarch64_unknown_linux_gnu="${FLAGS}"
if command -v llvm-ranlib >/dev/null 2>&1; then
    export RANLIB=llvm-ranlib
    export RANLIB_aarch64_unknown_linux_gnu=llvm-ranlib
fi
