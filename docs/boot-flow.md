# Boot flow

1. The stock ABL loads the recovery partition image (header v1: kernel = `Image.gz` + appended DTB,
   `recovery_dtbo`, ramdisk). `boot/mkimg.sh` builds it; the recovery DTBO is generated from `boot/n9-ovl.dts`.
2. Booting the recovery partition is arranged through the Android BCB in `misc` (`boot-recovery`).
3. `/init` (`boot/initramfs/init`, busybox) mounts the root described on the kernel command line
   (`arch.root=userdata:@` for the btrfs subvolume; `arch.rescue=` as fallback), shows an optional logo, and
   switches root to systemd.
4. Limits enforced by the build script: uncompressed `Image` < 49.5 MB, DTB < 2 MiB, image <= 64 MiB.

Do **not** flash `abl` or `xbl`: the vendor logo lives there and a bad write can brick the device.
