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

## Documentation

- [docs/porting-guide.md](docs/porting-guide.md) - the full story and technique, stage by stage: persuading the stock
  bootloader (ABL) to boot a mainline kernel (DTB with symbols, board-id overlay in the recovery DTBO, boot image header),
  display and touch, remote processors, Wi-Fi/modem, stability (eMMC CQE), btrfs without Android, boot counter and rescue
  root, kernel performance tuning with numbers, power, camera, sensors, and a list of what does not work.
- [docs/audio.md](docs/audio.md) - audio bring-up: symptoms, causes, fixes and checks (speaker, microphone, calls, video).
- [docs/sleep-and-power.md](docs/sleep-and-power.md) - idle power (the interconnect `sync_state` finding, 0.8 W to a
  normal idle), screen/GPS drains, charging and fuel gauge, and the honest state of suspend.
- [docs/status.md](docs/status.md) - what works and what does not, [docs/boot-flow.md](docs/boot-flow.md),
  [docs/kernel.md](docs/kernel.md).

## Highlights

- **Stock bootloader, mainline kernel.** The unlocked ABL boots a 7.3 kernel from the recovery partition once the DTB has
  `__symbols__` (`dtc -@`), `msm-id`/`board-id` match, and a small `board-id <11 0>` overlay sits in the recovery DTBO.
  A BCB command in `misc` makes the normal power-on boot it. `abl`/`xbl` are never touched.
- **Display.** The bootloader's DSI scan-out had to be stopped before the DPU attaches its IOMMU domain, otherwise an
  SMMU fault storm ended in a secure-watchdog reset.
- **Audio.** SHM-bridge fix to start the ADSP, a DSP queue fix (PipeWire was spinning at 94 % CPU), a SoundWire frame fix
  and a codec reset-pin fix for the microphone, then two-way calls through the modem.
- **Stability.** Random silent SoC deaths came from eMMC command queueing; disabled in the DT.
- **Speed.** `ssbd=force-on` removed a firmware call from every kernel entry on the big cores:
  syscall 22.7 us to 1.09 us (0.22 us with `irqchip.gicv3_pseudo_nmi=0`), `find` 4.19 s to 0.11 s.
- **Idle power.** Interconnect providers waiting for a crypto device that had no driver kept DDR at 1804 MHz; releasing
  `sync_state` moved DDR to 547 MHz for 93 % of the time.
- **btrfs root without Android**, snapshots, rescue root and a boot-failure counter in the initramfs.
- **Camera:** one raw frame from the rear sensor (25 Oct 2026); a usable camera was not achieved.
- **Suspend does not reach deep sleep** - see [docs/sleep-and-power.md](docs/sleep-and-power.md).

## Shell update (5 Dec 2026)

- **Button navigation bar instead of edge gestures.** Gestures were unreliable on this panel, so the bottom bar now has
  three buttons - Recents, Home, Close (closes the active app; calls and alarms are protected) - and a narrow
  hide/show-keyboard toggle at the right edge. Edge gestures in the compositor are off by default (`N9_GESTURES=1`
  turns them back on).
- **App launch feedback.** A splash with the app icon is shown until the first window appears (8 s at most).
- **Less memory.** The hidden notification shade releases its GPU buffers after 20 s; the compositor-driven Recents
  view no longer spawns a duplicate client. Measured on the phone: about 980 MB used in the N9OS session versus
  about 1.6 GB in Plasma Mobile on the same system.
- **OTG tile** in quick settings (USB-C port dual role / charge only).
- **Fixed:** the shell could hang at start-up waiting forever for a D-Bus reply from UPower (black screen after
  unlock). All system/session D-Bus calls from `n9-sys` now have a 3 s reply timeout.
- **Auto-suspend** after 60 s of screen-off, power key wakes the phone.
- **The SoC now reaches CX shutdown in suspend** (7 December): the USB controller was never runtime-suspending and kept
  the main rail up; a one-line udev rule fixes it. See
  [docs/sleep-and-power.md](docs/sleep-and-power.md#update-7-december-2026-the-soc-reaches-cx-shutdown-in-suspend).
  Overnight drain is not measured yet.
- **Interface scale tile** (large / medium / small) that rescales the session live, without a restart.
- **Touches are ignored while the panel is off**; background polling no longer wakes the CPU every second with the
  screen off; a frozen media player can no longer hang the shell or the app manager (MPRIS calls have a reply ceiling
  and run off the main loop).
- The OTG tile remembers its setting across reboots.

## Screenshots of the Rust shell (prototype)

Captured during development with sample content; strings are partly Russian.

<p>
<img src="docs/screens/home.png" width="22%" alt="Home screen">
<img src="docs/screens/app-drawer.png" width="22%" alt="App drawer">
<img src="docs/screens/recents.png" width="22%" alt="Recent apps">
<img src="docs/screens/lock-screen-pin.png" width="22%" alt="Lock screen">
</p>
<p>
<img src="docs/screens/app-search.png" width="22%" alt="App search">
<img src="docs/screens/clock.png" width="22%" alt="Clock">
<img src="docs/screens/polkit-dialog.png" width="22%" alt="Authentication dialog">
</p>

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
