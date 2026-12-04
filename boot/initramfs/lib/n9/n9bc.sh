# n9bc.sh - boot counter record in misc, OUTSIDE the Android BCB (GPL-2.0). Meizu Note 9 (m1923).
# One file for both sides: sourced by the initramfs /init (busybox ash, B=/bin/busybox) and by
# /usr/bin/n9-bootcount in the rootfs (bash, B empty -> coreutils). POSIX sh only.
#
# misc layout (AOSP bootable/recovery/bootloader_message/include/bootloader_message/bootloader_message.h):
#   0x00000-0x007FF  bootloader_message: command[32] status[32] recovery[768] stage[32] reserved[1184]
#                    (Qualcomm ABL Recovery.h uses the old struct command[32] status[32] recovery[1024] = 1088 B;
#                     RecoveryInit reads command[] from offset 0 on EVERY boot, WriteRecoveryMessage
#                     read-modify-writes these 1088 B on "fastboot reboot recovery/fastboot")
#   0x00800-0x03FFF  vendor space (bootloader; 2K-4K optionally bootloader_message_ab)
#   0x04000-0x07FFF  wipe_package (uncrypt, A/B only)
#   0x08000-0x0FFFF  system space (virtual A/B message, memtag; Android 11+)
#   0x10000-...      undefined by AOSP. misc here is 1 MiB, the 23.10 backup (md5 b6d81b36...) is all zeros.
# Our record: offset 0x40000 (256 KiB) = 512-byte sector 512, one sector, 4 KiB aligned:
#   "N9BC1 fail=<0-99> boots=<0-999999> pwroff=<0|1> ck=<n>\n" + NUL padding to 512 B
# Why not in the BCB (e.g. recovery[] at +64): every boot writes the counter; a torn/failed write of the sector that
# holds command[] would lose "boot-recovery" (cold start -> Android or loop). A separate sector can only lose the
# counter, which then reads as "corrupt" -> 0. Android recovery/ABL rewrite only the first 1088-2048 B, never 0x40000.
# Safety: we write ONLY if the 512 B are all zero or already start with "N9BC1 "; anything else = "foreign" -> no write.
# The device is resolved by GPT PARTNAME=misc (uevent), never by number; nothing else is ever written here.
N9BC_SECTOR=512
N9BC_MAXF=99
N9BC_STATE=nodev; N9BC_DEV=""; N9BC_FAIL=0; N9BC_BOOTS=0; N9BC_PWROFF=0
n9bc_ck() { echo $(( ($1 * 131 + $2 * 31 + $3 * 7 + 40503) % 65521 )); }

# n9bc_open : find misc by PARTNAME, check size; sets N9BC_DEV (0 = ok)
n9bc_open() {
  N9BC_DEV=""; N9BC_STATE=nodev
  for _u in /sys/class/block/*/uevent; do
    ${B-} grep -qx "PARTNAME=misc" "$_u" 2>/dev/null || continue
    _n=$(${B-} sed -n 's/^DEVNAME=//p' "$_u"); _sz=$(${B-} cat "${_u%/uevent}/size" 2>/dev/null)
    [ -n "$_n" ] && [ -e "/dev/$_n" ] || continue
    [ "${_sz:-0}" -gt $((N9BC_SECTOR + 1)) ] 2>/dev/null || return 1
    N9BC_DEV=/dev/$_n; return 0
  done; return 1
}
n9bc_raw() { ${B-} dd if="$N9BC_DEV" bs=512 skip=$N9BC_SECTOR count=1 2>/dev/null; }

# n9bc_read : sets N9BC_STATE = empty|ok|corrupt|foreign|nodev and N9BC_FAIL/BOOTS/PWROFF (0 unless ok)
n9bc_read() {
  N9BC_FAIL=0; N9BC_BOOTS=0; N9BC_PWROFF=0
  [ -n "$N9BC_DEV" ] || n9bc_open || { N9BC_STATE=nodev; return 1; }
  _nz=$(( $(n9bc_raw | ${B-} tr -d '\000' | ${B-} wc -c) + 0 ))
  [ "$_nz" = 0 ] && { N9BC_STATE=empty; return 0; }
  _l=$(n9bc_raw | ${B-} tr -d '\000' | ${B-} head -n 1)
  case "$_l" in "N9BC1 "*) ;; *) N9BC_STATE=foreign; return 1;; esac
  _f=$(echo "$_l" | ${B-} sed -nE 's/^N9BC1 fail=(0|[1-9][0-9]?) boots=(0|[1-9][0-9]{0,5}) pwroff=([01]) ck=(0|[1-9][0-9]{0,4})$/\1 \2 \3 \4/p')
  set -- $_f
  if [ $# = 4 ] && [ "$(n9bc_ck $1 $2 $3)" = "$4" ]; then
    N9BC_FAIL=$(( $1 + 0 )); N9BC_BOOTS=$(( $2 + 0 )); N9BC_PWROFF=$3; N9BC_STATE=ok; return 0
  fi
  N9BC_STATE=corrupt; return 0
}

# n9bc_write FAIL BOOTS PWROFF : writes one sector, fsync, reads back. Refuses nodev/foreign.
n9bc_write() {
  case "$N9BC_STATE" in empty|ok|corrupt) ;; *) return 1;; esac
  _f=$1; _b=$2; _p=$3
  [ "$_f" -gt $N9BC_MAXF ] && _f=$N9BC_MAXF; [ "$_b" -gt 999999 ] && _b=0
  _r="N9BC1 fail=$_f boots=$_b pwroff=$_p ck=$(n9bc_ck $_f $_b $_p)"
  _t=${N9BC_TMP:-/run/n9bc.$$}
  echo "$_r" >"$_t" || return 1
  ${B-} dd if=/dev/zero bs=1 count=$((511 - ${#_r})) 2>/dev/null >>"$_t"
  ${B-} dd if="$_t" of="$N9BC_DEV" bs=512 seek=$N9BC_SECTOR count=1 conv=notrunc,fsync 2>/dev/null || { ${B-} rm -f "$_t"; return 1; }
  ${B-} rm -f "$_t"
  _l=$(n9bc_raw | ${B-} tr -d '\000' | ${B-} head -n 1)
  [ "$_l" = "$_r" ] && { N9BC_STATE=ok; N9BC_FAIL=$_f; N9BC_BOOTS=$_b; N9BC_PWROFF=$_p; return 0; }
  return 1
}

# BCB command[] (offset 0, 32 B): read only, plus two narrow writers used on explicit request.
n9bc_bcb_cmd() { ${B-} dd if="$N9BC_DEV" bs=32 count=1 2>/dev/null | ${B-} tr -d '\000' | ${B-} tr -c 'a-z0-9-' '?'; }
# write "boot-recovery\0" (14 B) at 0 - same bytes as ml-standalone n9lib.sh n9_bcb_set; only if command[] is empty
n9bc_bcb_arm() {
  [ -n "$N9BC_DEV" ] || return 1; [ -z "$(n9bc_bcb_cmd)" ] || return 1
  printf 'boot-recovery\0' | ${B-} dd of="$N9BC_DEV" bs=14 count=1 conv=notrunc,fsync 2>/dev/null
}
# zero command[32] only (n9lib.sh n9_bcb_clear zeroes 64 B = command+status; status is unused by ABL)
n9bc_bcb_clear() { [ -n "$N9BC_DEV" ] || return 1; ${B-} dd if=/dev/zero of="$N9BC_DEV" bs=32 count=1 conv=notrunc,fsync 2>/dev/null; }
