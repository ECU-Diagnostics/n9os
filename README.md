# N9OS - native Arch Linux on the Meizu Note 9

A port of Arch Linux ARM to the **Meizu Note 9 (m1923, Qualcomm SM6150)** that boots straight into Linux:
no Android underneath, a **mainline kernel** (linux-next 7.3.0-next), root on **btrfs**, and an experimental
touch shell written from scratch in **Rust**.

> **Warning.** Flashing phone firmware can permanently brick the device. This repository is a development
> snapshot, not a polished installer. Never write `abl`/`xbl`, keep a full partition backup, and expect to need
> fastboot/EDL knowledge. You use everything here at your own risk.

## State at a glance

Working (see [docs/status.md](docs/status.md) for details): mainline boot, display, touchscreen, audio
(speaker, microphone, voice calls), video playback, Wi-Fi, modem/mobile data, eMMC, btrfs root with snapshots,
GPU-accelerated rendering in the shell, and fixes for random freezes (eMMC CQE) and idle power (interconnect
`sync_state`).

Not finished: the shell is a **prototype**; suspend does not really work; camera, sensors, and some peripherals are
unfinished or unconfirmed. Some code comments and UI strings are in Russian.

## Layout

```
kernel/
  patches/        49-patch series on linux-next next-20261023 (board DT, drivers, fixes)
  patches-live/   later fixes not yet folded into the series (reference)
  dts/            final device-tree sources (sm6150-meizu-m1923*.dts[i])
  config/         kernel config fragment + the full config that ran on the phone
boot/
  mkimg.sh        builds the recovery-partition boot image (kernel+DTB, DTBO, initramfs, AVB footer)
  pack.sh         repacks parts into an image
  n9-ovl.dts      board-id overlay required by the stock bootloader
  initramfs/      busybox /init: btrfs/f2fs/ext4 root, rescue fallback, boot counter, charger mode
system/
  boot-companions/  rootfs side of the boot counter / charger mode (+ installer)
  units/            systemd units, polkit/D-Bus files for the session, wake daemon, app daemon
shell/            Rust crates (compositor, gfx/gpu, shell, lock, settings, notifications, clock, ...)
docs/             status, boot flow, kernel notes
```

## Building (outline)

1. Kernel: take linux-next `next-20261023`, apply `kernel/patches/*.patch` with `git am`, then
   `make defconfig` and merge `kernel/config/meizu-m1923.config` (`scripts/kconfig/merge_config.sh`).
   Build `Image.gz modules qcom/sm6150-meizu-m1923.dtb` with `LLVM=1 ARCH=arm64`.
2. Image: put a static busybox next to `boot/` (not included), then run `boot/mkimg.sh` (needs `dtc`,
   `mkbootimg`, `avbtool`, `cpio`). Adjust the paths at the top of the script. The image goes to the
   recovery partition; modules go into the root filesystem under `/usr/lib/modules/<release>`.
3. Rootfs: an Arch Linux ARM root on a btrfs subvolume `@` (kernel command line `arch.root=userdata:@`).
4. Shell: each crate in `shell/` is a standalone Cargo project (`cargo build --release`, cross-compile for
   `aarch64-unknown-linux-gnu`; see `shell/n9-comp/cross/`). Systemd units are in `system/units/`.

None of this has been packaged for general use; treat it as documentation of a working port.

## Not included

Vendor firmware and blobs, partition dumps, built images, the on-screen keyboard crate (licensing not reviewed),
and the `n9-icc-sync` service source. See [NOTICE.md](NOTICE.md) for licenses.
