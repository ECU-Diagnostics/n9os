# Source this file on the PC before the aarch64 n9-comp build:
#   source cross/aarch64-env.sh
# Host x86_64 builds use the system libseat. Do not source this for a native build.

if [ -n "${BASH_SOURCE:-}" ]; then
    _n9_cross=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
else
    _n9_cross="${PWD}/cross"
fi

export RUSTUP_HOME="${HOME}/n9os-build/rust/rustup"
export CARGO_HOME="${HOME}/n9os-build/rust/cargo"
export PATH="${CARGO_HOME}/bin:${PATH}"
export CARGO_TARGET_DIR="${HOME}/n9os-build/work/target-G1"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=clang
# libseat-sys probes dynamically unless this is set. The .pc Libs.private
# line then pulls libsystemd from the sysroot with an absolute -L.
export LIBSEAT_STATIC=1
export PKG_CONFIG_ALLOW_CROSS=1

if [ -x "${_n9_cross}/pkg-config-n9.sh" ]; then
    export PKG_CONFIG="${_n9_cross}/pkg-config-n9.sh"
elif [ -x "${PWD}/cross/pkg-config-n9.sh" ]; then
    export PKG_CONFIG="${PWD}/cross/pkg-config-n9.sh"
else
    export PKG_CONFIG="${HOME}/n9os-build/work/n9-comp/cross/pkg-config-n9.sh"
fi

echo "n9-comp aarch64: nice -n19 ionice -c3 cargo build --release -j3 --target aarch64-unknown-linux-gnu" >&2
unset _n9_cross
