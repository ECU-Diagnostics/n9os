#!/bin/bash
# pkg-config for the aarch64 n9-comp cross build.
# libseat comes from the static prefix and must not be rewritten by a sysroot.
# Every other package is resolved inside the phone sysroot.
set -euo pipefail

PREFIX=$HOME/n9os-build/work/n9-comp/third_party/libseat-aarch64
SYSROOT=$HOME/n9os-build/armroot
REAL=/usr/bin/pkg-config

libseat=0
for arg in "$@"; do
    case "${arg}" in
        *libseat*) libseat=1 ;;
    esac
done

if [[ "${libseat}" -eq 1 ]]; then
    unset PKG_CONFIG_SYSROOT_DIR || true
    unset PKG_CONFIG_LIBDIR || true
    export PKG_CONFIG_ALLOW_CROSS=1
    export PKG_CONFIG_PATH="${PREFIX}/lib/pkgconfig:${PREFIX}/share/pkgconfig:${PREFIX}/lib64/pkgconfig"
    exec "${REAL}" "$@"
fi

export PKG_CONFIG_SYSROOT_DIR="${SYSROOT}"
export PKG_CONFIG_LIBDIR="${SYSROOT}/usr/lib/pkgconfig:${SYSROOT}/usr/share/pkgconfig"
export PKG_CONFIG_ALLOW_CROSS=1
unset PKG_CONFIG_PATH || true
exec "${REAL}" "$@"
