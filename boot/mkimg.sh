#!/bin/bash
# mkimg.sh - reproducible Meizu Note 9 (m1923) mainline recovery image (GPL-2.0).
# Build host: any aarch64-capable cross toolchain machine, working dir ~/n9-build.
#
#   mkimg.sh [-n] [-m] [-c "extra cmdline"] [out.img]
#     -n  no kernel build (use what is in $O)       -m  skip modules (build/install)
#   env: SRC (default ~/n9-build/linux)  O (default ~/n9-build/out)  BOOT (assets, default ~/n9-build/boot)
#
# Steps:
#  1. config: defconfig + $SRC/arch/arm64/configs/meizu-m1923.config (merge_config), olddefconfig
#  2. make Image.gz modules qcom/sm6150-meizu-m1923.dtb (DTB built with -@, see dts Makefile), under a build lock
#     kernel release = <base>-n9-MMDDHHMM (LOCALVERSION), image = img/n9-<rel>.img
#  3. modules_install -> $O/modinst/usr/lib/modules/<rel> (+ tarball $O/modules-<rel>.tar)  (/lib is a symlink on the phone!)
#  4. recovery_dtbo: table (magic 0xd7b7ab1e, v0, 1 entry) with $BOOT/n9-ovl.dts (board-id <11 0>, fragment target=<&soc>)
#  5. ramdisk: busybox initramfs ($BOOT/init, busybox-static, logo.raw), cpio newc, gzip -9n
#  6. mkbootimg header v1 (kernel = Image.gz + DTB appended) + avbtool hash footer (recovery, 64 MiB, algorithm NONE)
# Limits (ABL): uncompressed Image < 49.5 MB, DTB < 2 MiB, image <= 64 MiB.
set -euo pipefail
B=$HOME/n9-build; SRC=${SRC:-$B/linux}; O=${O:-$B/out}; BOOT=${BOOT:-$B/boot}
BUILD=1; MODS=1; EXTRA="arch.failwait=600 consoleblank=0"
while getopts nmc: o; do case $o in n) BUILD=0;; m) MODS=0;; c) EXTRA="$OPTARG";; *) exit 1;; esac; done
shift $((OPTIND-1))
# per-image kernel release (…-n9-MMDDHHMM): an image and its modules tar can never be mixed up on the phone
if [ $BUILD = 1 ]; then LV="-$(date +%m%d%H%M)"; else R0=$(cat "$O/include/config/kernel.release"); LV=${R0#*-n9}; fi
MK=(make -C "$SRC" O="$O" LLVM=1 ARCH=arm64 LOCALVERSION="$LV")
DTC=$O/scripts/dtc/dtc
CFG=$SRC/arch/arm64/configs/meizu-m1923.config

if [ $BUILD = 1 ]; then
  export O CFG; mkdir -p "$O"; export T="Image.gz qcom/sm6150-meizu-m1923.dtb"; [ $MODS = 1 ] && T="$T modules"
  # whole config+build under the shared build lock
  bash -c '
    set -e; "$@" defconfig >/dev/null
    "$0"/scripts/kconfig/merge_config.sh -m -O "$O" "$O/.config" "$CFG" > "$O/merge.log" 2>&1
    "$@" olddefconfig >/dev/null
    "$@" -j8 $T > "$O/build.log" 2>&1' "$SRC" "${MK[@]}" || { tail -40 "$O/build.log"; exit 1; }
fi
REL=$(cat "$O/include/config/kernel.release")
IMG=$O/arch/arm64/boot/Image; DTB=$O/arch/arm64/boot/dts/qcom/sm6150-meizu-m1923.dtb
OUT=${1:-$B/img/n9-$REL.img}; mkdir -p "$(dirname "$OUT")"
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT

# limits
ISZ=$(stat -c %s "$IMG"); DSZ=$(stat -c %s "$DTB")
[ "$ISZ" -lt 49500000 ] || { echo "Image $ISZ >= 49.5 MB: ABL will refuse"; exit 1; }
[ "$DSZ" -lt 2097152 ] || { echo "DTB $DSZ >= 2 MiB"; exit 1; }
"$DTC" -q -I dtb -O dts "$DTB" > "$W/chk.dts"; grep -q '__symbols__' "$W/chk.dts" || { echo "DTB has no __symbols__ (need -@)"; exit 1; }

# modules
if [ $MODS = 1 ] && grep -q '^CONFIG_MODULES=y' "$O/.config"; then
  rm -rf "$O/modinst"
  nice -n19 "${MK[@]}" INSTALL_MOD_PATH="$O/modinst/usr" INSTALL_MOD_STRIP=1 modules_install > "$O/modinst.log" 2>&1
  rm -f "$O/modinst/usr/lib/modules/$REL/build" "$O/modinst/usr/lib/modules/$REL/source"
  rm -f "$O"/modules-*.tar
  tar -C "$O/modinst" -cf "$O/modules-$REL.tar" usr/lib/modules/"$REL"
fi

# recovery_dtbo table
"$DTC" -q -@ -I dts -O dtb -o "$W/ovl.dtbo" "$BOOT/n9-ovl.dts"
python3 -I - "$W/ovl.dtbo" "$W/dtbo.img" <<'EOF'
import struct, sys
d = open(sys.argv[1], 'rb').read()
hdr, ent = 32, 32
# dt_table_header: magic total_size header_size dt_entry_size dt_entry_count dt_entries_offset page_size version
h = struct.pack('>8I', 0xd7b7ab1e, hdr + ent + len(d), hdr, ent, 1, hdr, 4096, 0)
# dt_table_entry: dt_size dt_offset id rev custom[4]
e = struct.pack('>8I', len(d), hdr + ent, 0, 0, 0, 0, 0, 0)
open(sys.argv[2], 'wb').write(h + e + d)
EOF

# ramdisk
R=$W/rd; mkdir -p $R/{bin,sbin,etc,proc,sys,dev,run,tmp,newroot,ud,config}
install -m755 "$BOOT/init" $R/init; install -m755 "$BOOT/busybox-static" $R/bin/busybox; ln -s busybox $R/bin/sh
[ -f "$BOOT/logo.raw" ] && install -m644 "$BOOT/logo.raw" $R/logo.raw
find $R -exec touch -h -d @0 {} +
( cd $R && find . -mindepth 1 | LC_ALL=C sort | cpio -o -H newc -R 0:0 --quiet ) | gzip -9n > "$W/ramdisk"

# boot image (cmdline as the verified mkL.sh; ABL appends root=PARTUUID.. rootwait ro init=/init androidboot.*)
cat "$O/arch/arm64/boot/Image.gz" "$DTB" > "$W/kernel"
CMD="console=ttyMSM0,115200n8 earlycon=qcom_geni,0x880000 pd_ignore_unused clk_ignore_unused ignore_loglevel printk.devkmsg=on keep_bootcon $EXTRA"
mkbootimg --header_version 1 --kernel "$W/kernel" --ramdisk "$W/ramdisk" --recovery_dtbo "$W/dtbo.img" \
  --base 0 --kernel_offset 0x8000 --ramdisk_offset 0x1000000 --tags_offset 0x100 --pagesize 4096 \
  --cmdline "$CMD" -o "$OUT"
avbtool add_hash_footer --image "$OUT" --partition_size 67108864 --partition_name recovery --algorithm NONE
echo "release $REL  Image $ISZ  dtb $DSZ"
echo "image $OUT $(md5sum < "$OUT" | cut -c1-32)"
[ -f "$O/modules-$REL.tar" ] && echo "modules $O/modules-$REL.tar"
exit 0
