#!/bin/bash
# Cross-build seatd 0.9.1 as a static libseat for aarch64.
# Run on the build host. Do not install into the shared armroot.
set -euo pipefail

PREFIX=$HOME/n9os-build/work/n9-comp/third_party/libseat-aarch64
SYSROOT=$HOME/n9os-build/armroot
VERSION=0.9.1
WORKDIR="${TMPDIR:-/tmp}/n9-seatd-${VERSION}-src"
CROSSFILE="${TMPDIR:-/tmp}/n9-seatd-cross.txt"

case "${PREFIX}" in
    "${SYSROOT}"|"${SYSROOT}"/*)
        echo "refusing to install libseat into armroot" >&2
        exit 1
        ;;
esac

if ! command -v clang >/dev/null || ! command -v meson >/dev/null; then
    echo "clang and meson are required" >&2
    exit 1
fi

AR=llvm-ar
command -v llvm-ar >/dev/null || AR=ar
STRIP=llvm-strip
command -v llvm-strip >/dev/null || STRIP=strip

rm -rf "${WORKDIR}"
mkdir -p "${WORKDIR}"
TARBALL="$(mktemp)"
cleanup() { rm -f "${TARBALL}"; }
trap cleanup EXIT

if ! curl -fL --retry 3 -o "${TARBALL}" "https://git.sr.ht/~kennylevinsen/seatd/archive/${VERSION}.tar.gz"; then
    curl -fL --retry 3 -o "${TARBALL}" "https://github.com/kennylevinsen/seatd/archive/refs/tags/${VERSION}.tar.gz"
fi
tar -xzf "${TARBALL}" -C "${WORKDIR}" --strip-components=1

license=""
for candidate in LICENSE COPYING LICENSE.md; do
    if [[ -f "${WORKDIR}/${candidate}" ]]; then
        license="${WORKDIR}/${candidate}"
        break
    fi
done
if [[ -z "${license}" ]] || ! grep -q MIT "${license}"; then
    echo "seatd ${VERSION} license is not MIT; refusing to build" >&2
    exit 1
fi

cat > "${CROSSFILE}" <<EOF
[binaries]
c = 'clang'
cpp = 'clang++'
ar = '${AR}'
strip = '${STRIP}'
pkg-config = 'pkg-config'

[host_machine]
system = 'linux'
cpu_family = 'aarch64'
cpu = 'aarch64'
endian = 'little'

[built-in options]
c_args = ['--target=aarch64-unknown-linux-gnu', '--sysroot=${SYSROOT}']
c_link_args = ['--target=aarch64-unknown-linux-gnu', '--sysroot=${SYSROOT}', '-fuse-ld=lld']
cpp_args = ['--target=aarch64-unknown-linux-gnu', '--sysroot=${SYSROOT}']
cpp_link_args = ['--target=aarch64-unknown-linux-gnu', '--sysroot=${SYSROOT}', '-fuse-ld=lld']
EOF

# Meson must see the sysroot libsystemd. The n9 pkg-config wrapper is not used here.
export PKG_CONFIG_SYSROOT_DIR="${SYSROOT}"
export PKG_CONFIG_LIBDIR="${SYSROOT}/usr/lib/pkgconfig:${SYSROOT}/usr/share/pkgconfig"
export PKG_CONFIG_ALLOW_CROSS=1
unset PKG_CONFIG_PATH || true

meson setup "${WORKDIR}/build" "${WORKDIR}" \
    --cross-file "${CROSSFILE}" \
    --prefix "${PREFIX}" \
    --buildtype release \
    -Ddefault_library=static \
    -Dlibseat-logind=systemd \
    -Dlibseat-seatd=enabled \
    -Dlibseat-builtin=enabled \
    -Dserver=disabled \
    -Dexamples=disabled \
    -Dman-pages=disabled \
    -Dwerror=false

meson compile -C "${WORKDIR}/build"
meson install -C "${WORKDIR}/build"

liba="$(find "${PREFIX}" -name 'libseat.a' -print -quit)"
if [[ -z "${liba}" ]]; then
    echo "static libseat.a was not installed under ${PREFIX}" >&2
    exit 1
fi
libdir="$(dirname "${liba}")"

# Drop plugin .so files. Both backends are compiled into libseat.a.
find "${PREFIX}" -name 'libseat*.so' -o -name 'libseat*.so.*' | while read -r so; do
    echo "removing unexpected shared object ${so}" >&2
    rm -f "${so}"
done

# pkg-config --static (LIBSEAT_STATIC=1) must emit an absolute sysroot -L.
# Requires.private: libsystemd would resolve the host .pc because the wrapper
# unsets PKG_CONFIG_SYSROOT_DIR for libseat queries.
write_pc() {
    local dest="$1"
    mkdir -p "$(dirname "${dest}")"
    cat > "${dest}" <<EOF
prefix=${PREFIX}
libdir=${libdir}
includedir=${PREFIX}/include

Name: libseat
Description: Seat management library (static, systemd logind + seatd builtin)
Version: ${VERSION}
Libs: -L\${libdir} -lseat
Libs.private: -L${SYSROOT}/usr/lib -lsystemd -lrt
Cflags: -I\${includedir}
EOF
}

write_pc "${libdir}/pkgconfig/libseat.pc"
write_pc "${PREFIX}/lib/pkgconfig/libseat.pc"
write_pc "${PREFIX}/share/pkgconfig/libseat.pc"

echo "libseat ${VERSION} static installed to ${PREFIX}"
echo "library: ${liba}"
