# Status: what works and what does not

Device: Meizu Note 9 (m1923, Qualcomm SM6150 / "Talos" family), eMMC storage, 4.14 vendor kernel originally.
Kernel base: linux-next `next-20261023` (7.3.0-next) plus the patch series in `kernel/patches/`.

## Works (confirmed on hardware during development)

- Boot of a mainline kernel through the stock bootloader (recovery partition carries kernel + initramfs; the DTB
  needs `__symbols__` and a board-id overlay, see `boot/n9-ovl.dts`).
- Display (Himax HX83112A panel, DPU/DSI), touchscreen (Himax HX83112A touch), hardware keys, vibrator.
- Audio: speaker, microphone, two-way voice calls through the modem; video playback with sound in a browser.
- Wi-Fi (WCN3990 / ath10k) and the modem (MPSS, IPA, rmtfs); mobile data was reported working after the
  modem-restart fixes.
- Storage: eMMC; root filesystem on btrfs (subvolumes `@`, `@home`, `@var_log`, `@pkg`, `@snapshots`, zstd compression),
  snapshots via a pacman hook, scrub timer.
- Boots straight into Linux with no Android underneath (since 2026-10-25). The initramfs falls back to a rescue
  root and has a boot counter in `misc`.
- Adreno 612 GPU: EGL/GLES is used by the Rust shell.
- Stability: the random "silent SoC death" under I/O load was traced to the eMMC command queue (CQE); it is
  disabled in the DT (`supports-cqe` removed).
- Idle power: the interconnect providers waited forever for `sync_state` (no crypto driver bound), keeping all buses
  at maximum and DDR at 1804 MHz. Writing `1` to the providers' `state_synced` after boot (the `n9-icc-sync`
  service, see below) dropped DDR to 547 MHz.
- Boot-time and CPU performance work: `ssbd=force-on` was found to make the big cores much slower in syscall-heavy
  workloads (an SMC on every EL0 entry/exit); the final command line avoids that cost.

## Prototype / partial

- **Shell (`shell/`)**: a from-scratch Wayland compositor (smithay) plus panels, launcher, lock screen, settings,
  notifications, clock, polkit agent, dialer/SMS UIs and a session manager, written in Rust. It runs on the phone but
  is a prototype: rough edges, no packaging beyond example units, UI strings are partly Russian.
- Suspend: not working in practice (deep-sleep counters stay at zero); the phone runs with a sleep inhibitor.
- Sensors: need a patched `libssc`; not part of this repo.
- USB OTG / dual-role: in the DT, behaviour not fully verified.

## Not done / not confirmed

- Camera: sensor drivers and a libcamera tuning were drafted; no working camera.
- Fingerprint reader: not attempted.
- GPS/GNSS, Bluetooth, NFC-class features: bring-up attempted or enabled in DT, not confirmed here.
- The modem reported `sim-missing` on the test unit late in development, so calls/SMS were not re-tested afterwards.

## About `n9-icc-sync`

The service itself lives only on the phone and its source was not available when this snapshot was prepared, so it is
not included. Its behaviour: 30 s after `/run/n9-gold.ready` appears it writes `1` (no newline) to `state_synced` of the
two interconnect providers; a boot-id based guard disables it after two consecutive early crashes. The proper fix is
to build `CONFIG_CRYPTO_DEV_QCOM_QCE=m` or disable the crypto node in the DT.
