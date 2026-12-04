# Porting guide: native Arch Linux on the Meizu Note 9

This is the long-form history and technique of the port: how a mainline kernel was made to boot through the
stock bootloader of a Qualcomm SM6150 phone, how each subsystem was brought up, what broke on the way, and what
the final state is. It is written from the development notes and measurement reports kept during the work
(24 October - 3 November 2026). Companion documents:

- [status.md](status.md) - short "works / does not work" list
- [audio.md](audio.md) - the audio bring-up in detail
- [sleep-and-power.md](sleep-and-power.md) - idle power, suspend, battery
- [boot-flow.md](boot-flow.md) and [kernel.md](kernel.md) - reference notes

**How to read confidence levels.** Statements are tagged where it matters:

- *confirmed* - observed on the phone (logs, measurements, or by ear/eye during testing);
- *reported* - stated in the development notes, but no raw evidence is in this repository;
- *not confirmed* - written, drafted or planned, but never verified on hardware;
- *hypothesis* - an explanation that fits the data but was not proven.

Device: Meizu Note 9 (model m1923), Qualcomm SM6150 ("Talos" family, close relative of QCS615), about 3.6 GB of usable RAM,
eMMC storage (not UFS - an early assumption that was wrong), 1080x2244 Himax HX83112A touch-and-display panel,
Adreno 612 GPU, WCN3990 Wi-Fi/Bluetooth, WCD9375 codec with a FourSemi FS1603 speaker amplifier.
Kernel: linux-next `next-20261023` (7.3.0-next) plus the patches in `kernel/patches/`.

Contents

1. [Strategy and ground rules](#1-strategy-and-ground-rules)
2. [Getting the stock bootloader to accept a mainline kernel](#2-getting-the-stock-bootloader-to-accept-a-mainline-kernel)
3. [Board bring-up: surviving the first boots](#3-board-bring-up-surviving-the-first-boots)
4. [Display and touch](#4-display-and-touch)
5. [Remoteprocs: ADSP, CDSP, modem](#5-remoteprocs-adsp-cdsp-modem)
6. [Audio and video](#6-audio-and-video)
7. [Wi-Fi, modem, mobile data, calls](#7-wi-fi-modem-mobile-data-calls)
8. [Stability: the random SoC deaths](#8-stability-the-random-soc-deaths)
9. [Storage: btrfs without Android](#9-storage-btrfs-without-android)
10. [Boot chain, rescue and boot counter](#10-boot-chain-rescue-and-boot-counter)
11. [Performance work](#11-performance-work)
12. [Power](#12-power)
13. [Camera](#13-camera)
14. [Sensors, Bluetooth, USB, other hardware](#14-sensors-bluetooth-usb-other-hardware)
15. [User interface: from Plasma Mobile to a Rust shell](#15-user-interface-from-plasma-mobile-to-a-rust-shell)
16. [What does not work](#16-what-does-not-work)
17. [Lessons and traps](#17-lessons-and-traps)

---

## 1. Strategy and ground rules

Goal: a phone running plain Arch Linux on a **mainline** kernel with no Android underneath, all hardware working
where possible, a custom boot logo, no fingerprint reader needed.

Decisions made at the start (23 October):

- **Mainline, not the vendor kernel.** The Qualcomm CAF 4.14 kernel was kept only as a fallback. Before the mainline
  kernel booted, a first Arch root filesystem ran as a chroot-style root under Android on the vendor 4.14 kernel;
  that was only useful for preparing packages (it needed pacman sandbox options disabled - no Landlock - and
  systemd 262 did not work there for lack of `openat2`).
- **Never touch `abl` or `xbl`.** The vendor boot logo lives in the signed bootloader chain; writing those
  partitions risks a hard brick. The logo is not changed - at most the kernel paints over it. Fastboot is only used
  with someone holding the phone (button combinations are needed).
- **Android stays as a safety net until the system is proven**, then goes away (section 9).
- **Back up everything first.** A full partition dump was taken before any write (stock partitions, then a later
  complete image including all 80 partitions and the root filesystem).

The phone has no serial console available in normal use, so most debugging relied on **pstore** (ramoops): the
console and ftrace of the previous boot survive in reserved memory across a watchdog reset and could be read after
the next boot (first from Android, later from Arch itself).

A warning that applies to the 4.14 era only: reading some sysfs/debugfs files on the vendor kernel crashed the phone
(a panic on 23 October), so such reads were banned during the early work.

---

## 2. Getting the stock bootloader to accept a mainline kernel

The bootloader is Qualcomm's ABL (an edk2 `LinuxLoader`), the device is unlocked, A-only (no slots), and
`fastboot boot` does not work. A kernel therefore has to live in a flashed partition. The recovery partition was
chosen to carry the Arch kernel + initramfs (it is large enough and Android's normal `boot` partition stays
untouched as a fallback).

### 2.1 What the ABL requires (all *confirmed* by the fact that the kernel booted)

1. **Boot image header v1** with a kernel (`Image.gz` with the DTB appended), a ramdisk, and a
   **`recovery_dtbo`** blob. Parameters used: base 0, kernel offset `0x8000`, ramdisk offset `0x1000000`,
   tags offset `0x100`, page size 4096. See `boot/mkimg.sh`.
2. **An AVB footer** on the image (hash footer, `algorithm NONE`, partition size 64 MiB). The unlocked bootloader
   does not appear to verify a signature (the image boots with `algorithm NONE`); the footer is added because stock
   images carry one.
3. **The base DTB must carry `__symbols__`.** The ABL uses an old libufdt to apply overlays, and overlay
   fixups need symbols in the base. So the base DTB is compiled with `dtc -@`.
4. **Board identification.** The ABL selects the device tree by `qcom,msm-id` and `qcom,board-id`. The base DTB
   declares `qcom,msm-id = <355 0>` and `qcom,board-id = <0 0>`. The ABL then **applies an overlay from the DTBO**
   and rewrites parts of the root node.
5. **The DTBO overlay must use `board-id <11 0>`** (the value the phone's bootloader looks for) and must target
   `<&soc>` so that libufdt produces `__fixups__` correctly. The overlay is nearly empty - it only exists to
   satisfy the matching - and is built from `boot/n9-ovl.dts`. The DTBO table is a small Android `dt_table`
   (magic `0xd7b7ab1e`, version 0, one entry).
6. The ABL **appends its own command line** (`root=PARTUUID=... rootwait ro init=/init androidboot.*`) to the one in
   the image header. Our `/init` ignores the Android-style `root=` and reads its own `arch.*` parameters.
7. Size limits enforced by `mkimg.sh`: uncompressed `Image` below 49.5 MB, DTB below 2 MiB, image at most 64 MiB.

A side effect worth knowing: because the ABL rewrites the root `compatible` to `qcom,sm6150-qrd` / `qcom,sm6150` /
`qcom,qrd`, drivers that match on the machine compatible (notably `qcom_pd_mapper`) see the QRD string rather than
the board's own. A patch adding `qcom,sm6150` to the pd-mapper match table was needed (live patch `07-pd-mapper`,
and see section 5).

### 2.2 First boot (24 October)

Writing was done from Android (`dd` into the recovery partition) and the phone was rebooted into recovery
(`adb reboot recovery`, or Volume-Up + Power). Result: the 7.3 kernel ran to the initramfs, the eMMC and the
(then still present) f2fs userdata partition worked, and a USB gadget network (NCM) gave a telnet/ssh shell. That
USB link was the only console for the first day.

### 2.3 Making the normal power-on boot Arch

Out of the box the ABL boots recovery only on request (Volume-Up + Power, or a flag). The trick: the Android
**bootloader control block (BCB)** in the `misc` partition. If its `command` field says `boot-recovery`, the ABL
goes to recovery on **every** start. A source/disassembly review of the ABL (done before relying on it) concluded:

- the ABL reads `command` on every boot, from any reset reason, including a cold start from a charging cable;
- the ABL **never erases** the command itself;
- consequently a broken image in the recovery partition means a real boot loop (ABL -> recovery -> panic -> ABL ...)
  with no automatic exit to Android. The exits are: Volume-Down + Power (fastboot), then flash a known-good image or a
  clean `misc`; as a last resort EDL.

With `boot-recovery` set permanently, the plain power button boots Arch. The initramfs can also *clear* the command
after repeated failures so that the next boot goes to Android (`arch.androidfail=`; disabled by default).

Useful button combinations (confirmed on this unit): Volume-Up + Power = the recovery slot (Arch); Volume-Down +
Power = fastboot; holding Power for about 10 seconds hard-resets a frozen phone.

### 2.4 Traps at this stage

- A bad "secure" GPIO access means an immediate **XPU violation reset** (see 3.1).
- Writing an image to recovery is only possible from Android (or fastboot) - there is no on-device installer.
- After any reset the BCB still says `boot-recovery`, so "reboot to Android" requires clearing it first.
- A flash script started while the phone state was not "Arch" could hang waiting for Android and keep a lock
  that blocked later runs.

---

## 3. Board bring-up: surviving the first boots

### 3.1 Secure resources and silent resets

SM6150 boots with TrustZone (TZ) and a hypervisor that protect resources with XPU (access-protection) units.
Touching a protected block does not give a bus error: the secure side resets the board. Early boots died this way.

Fixes carried in the series:

- **GPIOs** (patches 0006, 0008): initially *all* TLMM pins were reserved with `gpio-reserved-ranges` (temporary),
  then the reservation was replaced by a list that leaves only the pins the stock kernel drives itself - touch I2C,
  the debug UART, touch reset/interrupt, panel TE/reset, SD card detect.
- **NoC QoS** (0006, 0021): programming QoS on `aggre1_noc` and `mmss_noc` hung the bus and triggered the secure
  watchdog, so those register ranges are removed from the DT and the reason is recorded in the patch text. A later
  quiet-down patch (not in the series) made the interconnect driver skip nodes that have no `reg` instead of logging
  `-EINVAL`.
- **USB** (0004): `qcom,select-utmi-as-pipe-clk` on the USB node.
- **SHM bridge** (0012): see section 5.
- **SMMU** (0040): see section 4.

### 3.2 CPU and clocks

- CPU frequency tables were matched to the OSM LUT that `qcom-cpufreq-hw` reads back from the hardware (same as
  stock Android): silver cluster 1017.6 MHz and 1708.8 MHz, gold cluster 2016 MHz added, an entry that is not in
  the LUT dropped (patch 0020). CPU thermal trips at 90 C with cpufreq cooling were added; the stock `talos.dtsi`
  only has 115 C critical trips.
- During the hunt for random resets (section 8) the gold cluster was capped at 1209.6 MHz. It was later raised to
  2016 MHz again; the reports of 28-30 October show the big cores running at 2016 MHz.
- Cluster idle states (PSCI ids and latencies) were copied from the stock `lpm-levels` (patch 0020). Deep cpuidle was
  nonetheless kept off on the big cores as a workaround for the earlier hangs (see 12.3).
- `pd_ignore_unused clk_ignore_unused` stay on the kernel command line (see the end of section 11 for the full line).

---

## 4. Display and touch

Panel: **Himax HX83112A**, a *TDDI* chip (touch and display driver in one). Driver files in the series:
`drm/panel` driver for the m1923 panel (0028, 0029), DSI PHY supply request (0030), display DT (0031), Himax touch
driver adjustments (0009, 0010, 0043, 0047).

### 4.1 The long way to a picture (24 October morning)

Symptom: black screen, or an immediate secure-watchdog reset the moment the display driver bound.

Causes found, in order:

1. **The bootloader leaves the display scanning out its splash.** The DPU does not know about it. As soon as the
   msm driver attaches its own IOMMU domain, the still-running SSPP fetches from an unmapped address, the SMMU
   faults in a storm (context bank 5/11, stream ID `0x800`), and eventually the secure watchdog resets the board.
   - Patch **0040** gives the MDSS client an identity domain on SM6150 (stops the storm).
   - Patch **0045** (the real fix) makes the DPU **stop the bootloader's DSI timing engine** on every running DSI
     interface and wait a frame *before* attaching the IOMMU domain, exactly as the older MDP4/MDP5 code did. The
     first panel commands also stop timing out (-110) because the stale video stream is gone.
   - Resetting the whole MDSS block through its core BCR was tried first and made the secure side reset the board
     (boot reason `TZ-smmu-flt`), so it was rejected.
2. **The TDDI couples touch and display.** Touch only scans while the display side runs, and the panel power sequence
   resets the touch firmware. Resetting the touch controller at probe before the panel is up leaves the firmware stuck,
   reporting an event buffer of `0xEC` bytes every 1.3 s.
   - Patch 0043: the touch driver follows the panel (DRM panel follower), resets only when the panel is enabled, and
     treats all-`0xEB/0xEC/0xED` event buffers as "firmware not running" and resets.
   - Patch 0046: on a failed panel init, leave the chip powered and out of reset (cutting power also kills touch).
   - Patch 0047: defer *before* registering the input device (otherwise every probe retry created another input node).
3. **Backlight.** A black screen with the panel alive was `bl_power`; brightness is driven through the WLED
   backlight (range 0-4095 on this unit).

Result (*confirmed* 24 October morning): picture and touch. Touch was tested with five taps in the top-left, five
bottom-right and a full-height swipe; the axes are native (no remapping).

### 4.2 Residual noise

At every boot `dmesg` still contains `bootloader INTF did not stop` and one harmless SMMU fault during splash
handover (shortly after boot). They are noise, not a failure.

### 4.3 Display power-off bug

Turning the display off through DPMS in KWin once left the output unavailable (`Could not find logical output`) and
the power button could not wake it. Workarounds used: do not use DPMS for idle blanking; blank only the backlight
(WLED to 0), or set the compositor/session to turn the screen off through the shell. See
[sleep-and-power.md](sleep-and-power.md). A KWin freeze in `drm_read` was seen twice under load and analysed as a
race in KWin's no-op session rather than a kernel problem; it did not repeat afterwards.

### 4.4 GPU

Adreno 612 (a6xx family): the GPU node and zap shader/firmware are in the DT (0011, 0019). Mesa freedreno with
EGL/GLES is used by KWin (`KWIN_COMPOSE=O2ES`) and by the Rust shell. GPU frequency range as seen: 290 MHz minimum to
845 MHz; the bandwidth votes in the DT are 3 GB/s at 435 MHz and 7 GB/s at 845 MHz. No GPU benchmark was run
(*not confirmed* beyond "rendering works").

---

## 5. Remoteprocs: ADSP, CDSP, modem

All three Hexagon DSP subsystems are started with the stock firmware (copied from the phone's own partitions, not
included here). Firmware lives under `qcom/sm6150/meizu/m1923/` and the remoteprocs are `qcom_q6v5_pas` instances.

- **ADSP failed with `-22` ("error initializing firmware")** although every firmware segment hash matched. Cause: the
  SM6150 TrustZone reports the **SHM bridge** as available but cannot actually use it for `pas_init_image`. Patch
  **0012** disables the SHM bridge on SM6150 (SM8150, same TZ generation, was already on the list). After this the ADSP
  came up by itself at boot and QRTR showed its services (sysmon, servreg, TMD, the sensor service, SLIMbus).
- **CDSP** came up with a remoteproc overlay (the node shows `cdsp is now up`, services ssctl/servreg/TMD).
- **Modem (MPSS)**: needs the MSS power domain in `rpmhpd` (0024, binding 0025), a modem DT block (0026: `rmtfs`
  reserved memory, SMP2P, `mpss`, IPA; enabled later), and `CONFIG_RMNET` (0027). Userspace: `qrtr-ns`, `rmtfs`
  (shared memory + EFS), `tqftpserv`, ModemManager. `rmtfs_mem` is blacklisted as a module and loaded explicitly to
  create `/dev/qcom_rmtfs_mem`; a drop-in orders the services (after udev and after ADSP and `pd-mapper` are up,
  before NetworkManager).
- **pd-mapper**: the protection-domain mapper needs a domain list for the SoC. The series carries a change to use the
  QCS615 domain table for SM6150 (0032) and a later revert (0041); the version that ran on the phone adds a
  `qcom,sm6150` compatible entry pointing at the QCS615 table (live patch `07-pd-mapper`), because the ABL rewrites
  the root compatible (section 2.1).
- **LPASS macros** (0033): when the ADSP refuses macro clock requests (AFE returns `EBADPARAM`/`EUNSUPPORTED`), the VA/TX/RX
  macro runtime-resume handlers carried on, touching unclocked LPASS registers, which hung the bus and ended in a TZ
  watchdog reset. Patch 0033 makes the resume fail cleanly with `-EIO` if the core clock is not really enabled.

---

## 6. Audio and video

See [audio.md](audio.md) for the full story. In one paragraph: audio went from "ADSP does not boot" (SHM bridge) via
a sound card driver, an unreleased speaker amplifier (FS1603 driver, LPASS LPI pinctrl), a DSP queue bug that made
PipeWire spin at 94 % CPU, SoundWire frame-shape and codec reset problems that killed the microphone, to
**working speaker, microphone, earpiece with two-way voice calls through the modem, and video with sound in a
browser (24 October, about 16:30)**. Headset jack and headset microphone were never verified.

Video playback was confirmed with a browser (software decoding path assumed; hardware video decode was not
confirmed in the notes - *not confirmed*).

---

## 7. Wi-Fi, modem, mobile data, calls

### 7.1 Wi-Fi (WCN3990, `ath10k_snoc`)

Wi-Fi firmware runs *inside the modem subsystem* (`wlan_process`), so a modem crash takes Wi-Fi with it.

Facts and fixes:

- Firmware and board data are loaded from the board directory under `/usr/lib/firmware`.
- **Reboot-oops**: with `coredump_mask=0` the ath10k coredump teardown dereferenced a NULL `fw_crash_data` on reboot, which
  crashed the shutdown path (and the phone landed in Android). Live patch `0002-ath10k-coredump-null-check`.
- **Noise**: the firmware reports `chan info` events with frequency 0 about every two minutes; the driver logged
  `invalid frequency 0` and later got a small patch to ignore such events quietly. The interconnect `-EINVAL` line
  at boot was silenced the same way (see 3.1). These two were folded into the 27 October kernel.
- **Stable MAC**: NetworkManager was set to a stable MAC so the router sees one device (an earlier random MAC changed
  the lease at every boot; this also made the phone hard to find on the network).
- A watchdog service re-associates ath10k if Wi-Fi is dead after a modem restart.

### 7.2 Modem stability

Three separate problems were chased (24-28 October):

1. **Modem fatal about 40 s after start** (analysis, *confirmed by logs and source*): right after `modem is now up`
   `qrtr-ns` tries to announce the AP's services over GLINK. `announce_servers()` stopped at the first send error
   other than `-ENODEV`; GLINK returned `-EAGAIN` because the remote side had not yet given an rx-intent; the modem
   then never learned the AP services and gave up with `fatal error without message` exactly 40.0-40.1 s later. In every
   healthy start those lines are absent. IPA was *not* the cause (failures also occurred without it). Live patch
   `0001-net-qrtr-ns-retry-announce-on-EAGAIN` retries the announcement.
2. **Stop of the modem hung forever in IPA** (`gsi_channel_trans_quiesce`), so a modem restart froze the network
   until reboot. Fixed with a patched `ipa.ko` (loaded from the modules `updates/` directory) on 28 October.
   Together with a GLINK use-after-free on remote removal (each idr entry gets its own reference; three patch
   iterations) the restart path became survivable.
3. **Firmware crashes on the modem side** (28 October, *hypothesis only*): the log showed RF front-end errors
   (`rflm_qlnk_seq.c ... Qlink ... critical error`) and a WLAN firmware assertion in the power-save health monitor.
   Public sources had no direct match. The candidate causes ranked in the notes (WLAN firmware bug in power-save/key
   install, host sending a command the firmware dislikes, power/thermal, incomplete modem initialisation) were
   never conclusively separated; mitigations were the Wi-Fi watchdog and recording traces to pstore.

### 7.3 Mobile data and calls

- Data flows through `qrtr0` / `rmnet_ipa0` / `qmapmux0.*` with ModemManager and NetworkManager; MTU lowered to 1496.
  IPv4 only (IPv4v6 crashed ModemManager). A 27 October observation of "uplink without downlink" turned out to be a SIM
  without balance, not a bug; on 28 October the owner reported everything working.
- **Voice**: the DSP voice path (`q6voice`, `q6cvp`, `q6cvs`, `q6mvm`; PCM "VoiceMMode1") plus a small call-audio
  daemon that sets mixer routes and volumes. Incoming and outgoing calls were made with two-way audio (25 October,
  "heard perfectly"). Default route is the earpiece. **VoLTE/IMS does not work** (circuit-switched fallback only;
  chance of VoLTE rated as low, weeks of work).
- SMS: the stack was in place, but no message was ever confirmed to pass (*not confirmed*).
- After 31 October the modem reported `sim-missing`; calls and SMS were therefore not re-tested afterwards. A udev rule
  that stops ModemManager from probing the modem's AT port (it re-probed it in a loop on each boot) was added on 1
  November and is *not tested with a live SIM*.
- ModemManager once stayed **masked** for about 25 hours by another session on the phone (while a scope and ESP32
  were attached), which silently broke calls. A path watcher now unmasks it and the ESP32 is excluded by a udev
  `ID_MM_DEVICE_IGNORE` rule. Lesson: when calls vanish, check for a masked unit first.

---

## 8. Stability: the random SoC deaths

Symptom (24 October): the phone sometimes died silently - no panic, no pstore text, afterwards a TZ watchdog
bite as the reset reason.

1. **eMMC command queue (CQE).** Several kernel variants hung within 1-6 minutes under sustained I/O; the variant with
   the DT property `supports-cqe` **removed** survived 15 minutes of reading and 10 minutes of mixed load. Root cause
   attributed to `cqhci` on `sdhc_1`. Patch **0048** disables CQE in the DT. Never change the eMMC clock (HS400) on
   the fly through debugfs; it breaks the DLL.
2. After peripherals (Wi-Fi, modem, Bluetooth) were enabled, "hard LOCKUP" on CPUs 0-3 returned for a while on one test
   image; disabling `discard` on the f2fs root did not help. The detailed cause was not isolated in the notes; the later
   kernels (E2/E3) were stable in daily use, with the fixes in sections 5, 7 and 8.
3. **USB dock lockup** (27 October, 02:08, ~5.9 h after a dock was attached; *hypothesis, about 50 %*): the host-mode
   dwc3 saw repeated `-71` errors and hub resets, then two CPUs hung at bus level and the hard-lockup watchdog panicked.
   The "UFS offline" in that dump was just an empty card reader inside the dock. Advice: do not leave an unpowered dock
   attached overnight.
4. **Diagnostics left in place**: pstore/ramoops with ftrace of the modem, GLINK, SCM and charger paths (the `ath10k`
   functions were later removed from the trace filter because the software ECC encoder used 92 % of the big-core
   cycles under network load), plus a lightweight "black box" telemetry recorder that now `fsync`s every 10 s.

Final state per the 1 November report: no unexplained freezes in the recorded period.

---

## 9. Storage: btrfs without Android

Goal set on 24 October (14:10): the whole phone on **btrfs, no Android**. Reached on **25 October (04:27)**.

Steps (each rehearsed before the real move):

1. Tooling check: btrfs built into the kernel (not a module), initramfs able to mount btrfs.
2. **Rehearsal** on a spare partition: format, mount, scrub (0 errors), then restore the original ext4 and compare
   checksums (matched).
3. **Real migration**: the `userdata` partition became btrfs. Root lives in subvolume `@`; `@home`, `@var_log`, `@pkg`
   and `@snapshots` are separate subvolumes, all mounted with `compress=zstd:1`. Before the move the Arch root was
   archived (`tar` + zstd) and the stock partitions had been backed up. A full-device backup (all partitions plus root)
   was taken afterwards and verified.
4. **Snapshots**: a pre/post pacman hook (via a small `n9-snap` helper) creates snapshots; a scrub timer runs
   periodically. Rolling back to a snapshot needs `btrfs subvolume set-default` because the initramfs mounts the default
   subvolume ID. A kernel-stash helper keeps the matching kernel image and modules with each snapshot.
5. **Rescue root**: the former Android `custom` partition was repurposed as an ext4 rescue root; the initramfs falls
   into it automatically (section 10). The old stock contents of that partition are in the backup.
6. TRIM is not run automatically (a chunked trim-on-charger service exists but is disabled by default).

Traps: after `mkfs.btrfs`, a plain `mount` without `-t btrfs` may probe ext4 first; and an interrupted flash that
started while the phone state was not "Arch" could hang waiting for Android.

Disk performance as measured on 31 October: about 272 MB/s sequential and 5000 IOPS; btrfs compression did not cost
measurable time (30-35 ms with compression vs 36-38 ms without in a small-file test).

---

## 10. Boot chain, rescue and boot counter

Flow (see also [boot-flow.md](boot-flow.md)):

1. ABL (stock) reads the BCB in `misc`; the command `boot-recovery` sends it to the **recovery partition**, whose
   image contains our kernel, DTB and initramfs.
2. `/init` (busybox ash script in `boot/initramfs/`) parses `arch.*` options from the kernel command line, collects
   candidates for the root (`userdata:@` etc.), and **counts the boot** *before* mounting, in a sector of `misc`
   outside the BCB, so even a panic during mounting is counted.
3. After `arch.maxfail` (default 3) consecutive boots that were never confirmed by userspace, the rescue candidates
   are tried first. Userspace confirms a good boot with `n9-bootcount ok`; a power-off marker distinguishes a clean
   shutdown from a crash.
4. **Charger mode**: if the ABL reports a charger boot reason (`usb-charge`/`dc-charge`), `/init` starts
   `n9-charger.target` instead of the full system.
5. **pstore**: the previous boot's pstore content is copied to RAM at once and persisted to the root afterwards
   (a few small files, kept outside the snapshots in a separate subvolume where possible).
6. **Debug hold**: `arch.debug=hold` stops before mounting anything and opens a telnet shell over USB with
   `/dev/blk-<name>` links ready; `shell` drops to a console.
7. The only partitions ever written by `/init` are `misc` (counter, and the BCB command only when asked) and the chosen
   root (pstore copy).
8. The test suite for this script (28 scenarios in a sandbox with a mocked busybox) and a six-check test of the userspace
   part were run before flashing.

Kernel command line (from `mkimg.sh`, extended with the parameters in section 11):

```
console=ttyMSM0,115200n8 earlycon=qcom_geni,0x880000 pd_ignore_unused clk_ignore_unused ignore_loglevel
printk.devkmsg=on keep_bootcon  arch.root=userdata:@ arch.rescue=custom:custom arch.fstype=btrfs
```

The shipping build later switched the console to a null device (`console=ttynull`).

Recovery paths documented for the owner (button combinations, flash a known-good image, restore the stock partitions
from backup) are what the "don't brick it" advice in the README refers to.

Boot time (25 October, E2 kernel, before tuning): 26.4 s to a usable system (kernel 4.1 s + userspace 22.3 s). Boot-speed
changes (audio module loading went from 23 pauses of 0.2 s to 5, rmtfs/tqftpserv ordering, an early audio unit,
PipeWire waiting for the PCM device) brought the login manager up at about 9.7 s in a later measurement. Which of
these was applied and in what order is not spelled out in the notes (*reported*).

---

## 11. Performance work

### 11.1 The big-core syscall tax (31 October) - the single largest win

Observation: the application start was slow and `find` over a directory tree took 4.2 s, while the little cores were
much faster than the big ones.

Cause (*confirmed by microbenchmarks*): the firmware's **speculative-store-bypass mitigation (SSBD) was dynamic**.
On this SoC every entry to and exit from EL0 on the big cores calls into firmware (an SMC), which costs about 22 us per
kernel entry. A process that sets `PR_SPEC_DISABLE` made it worse.

Fix: kernel parameters. `ssbd=force-on` makes the mitigation permanent (no SMC on each transition), `swiotlb=8192`
(reduces the bounce buffer; frees 48 MB) and `irqchip.gicv3_pseudo_nmi=0` (removes a `dsb sy` on every syscall).

Measured on a big core (cpu7) unless noted:

| Measurement | Before | `ssbd=force-on` | + `pseudo_nmi=0` |
|---|---|---|---|
| `getppid()` | 22.7 us | 1.09 us | 0.22 us |
| `getppid()` on little core | - | 1.23 us | 0.26 us |
| pipe round trip (big) | 122 us | 32.6 us | 27.1 us |
| pipe round trip (little) | - | 21.3 us | 13.5 us |
| `kate` start (warm) | ~1010 ms | 578 ms | 500 ms |
| `qmlkonsole` start (warm) | ~1810 ms | 1245 ms | 1235 ms |
| `find` (warm cache) | 4.19 s | 0.22 s | 0.11 s |

(The three runs were made at different uptimes and swap states, so the start-up numbers are partly noise; the syscall
and pipe numbers do not depend on it.) Spectre-v4 protection stays enabled, just constant. `pseudo_nmi=0` costs the
stack trace of a stuck CPU on a hang; the hard-lockup detector and automatic reboot remain.

Final kernel command line additions (kept): `ssbd=force-on swiotlb=8192 irqchip.gicv3_pseudo_nmi=0`.

### 11.2 Tried and rejected

| Idea | Result |
|---|---|
| `kpti=0` | no measurable gain (kate 562 -> 556 ms); weakens KASLR; rejected |
| `rodata=noalias`, `cgroup.memory=nokmem` | only 7 MB of page tables saved, no speed-up; rejected |
| `nospectre_v2` | about 14 ms on app start; weakens protection; not used |
| Pinning apps to big cores (uclamp, `sched_energy_aware=0`) | a wrapper test claimed -24 %, but through the real launch path (7 rounds) no difference; the launch boost already does it |
| DRAM frequency requests | DRAM latency 141-151 ns regardless |
| mTHP 64K, fault-around 256K/1M | no effect |
| touch boost / frequency ramp | ramp losses only 0.1-3.1 ms |
| Font reduction (765 -> 55 faces) | within noise |
| KWin effects, QML/shader caches | already in place |
| GCC `-O0` vs `-O2` mitigation cost | within noise (1301 vs 1326 ms; 307 vs 303 ms) |

### 11.3 Memory

- A D-Bus signal leak in the auto-brightness helper (73 MB, growing 7 MB/h) was fixed (3.3 MB flat).
- Glibc malloc arenas limited and the Qt glyph atlas lowered: the compositor's PSS fell 284 -> 228 MB, GPU memory 152 -> 85-116 MB.
- Unneeded KDE modules and portal processes were stopped (they sat in a config file that the daemon did not read - it
  reads the Plasma-5 file name).
- Transparent huge pages set to `never`: system memory 1103 -> about 910 MB, `kate` 40.5 -> 23.6 MB.
- Free memory rose from 1347 MB to 1620-1850 MB (after the first round) and about 2150-2190 MB (after the second).
- Idle CPU load: 2.87 % -> 1.35 % of eight cores (tracing narrowed, modem port loop removed, black-box `fsync` throttled).
- Disk writes per 120 s after settle: 1028 -> 261-393.

Start-up of Qt apps remained dominated by Qt itself (about 200 libraries, 223 k symbols; no hot spot above 22 %).

---

## 12. Power

Full detail in [sleep-and-power.md](sleep-and-power.md). Short version:

- The **0.8 W idle drain** (about 200-235 mA with the screen off, 6 %/h) came from **all interconnect buses and DDR
  being held at maximum** because two interconnect providers waited forever for `sync_state`, which needs the
  `crypto` device to bind - and no crypto driver was built. A tiny service writes `1` to `state_synced` of the two
  providers 30 s after boot; DDR then sits at 547 MHz instead of 1804 MHz (93 % of the time).
- The screen did not blank on its own; GPS ran permanently; shade tiles polled scripts every 3-10 s. Each fixed.
- **Suspend does not reach deep sleep**: counters stay at zero; a sleep inhibitor keeps the phone awake. The scheduled
  alarm helper was proven from s2idle. See the document for details.

---

## 13. Camera

Rear camera: **Samsung S5KGM1** (48 MP class), front: **Samsung S5K3T1** (20 MP), plus an autofocus actuator
(**BU64253GWZ**) on the rear module. The stock DTBO lists a further sensor node (S5K5E9YU05 module information
exists in the stock files; the fourth `cam-sensor` node has no part number assigned).

What exists in mainline: CAMSS and CCI for SM6150 are in the tree and disabled on the board. What did not exist:
drivers for these sensors and the actuator, so they were written from the stock device tree and the vendor sensor
module descriptions (register tables, power sequence, MCLK, GPIOs).

Result:

- **First photograph from the rear camera on 25 October** (04:49 by file time, captured manually from a raw
  frame). A scene lit by a projector in a dark room, RAW10 packed 2000x1500, Bayer GRBG, black level
  64 LSB (verified on a dark frame: 64.0/64.0/64.1/64.0 means, p1 = 63, p99 = 66). The picture was dark because
  manual exposure was far too short, not because of a tuning problem.
- A libcamera 0.7.2 soft-ISP tuning for the GM1 was prepared: analog gain helper `code/32` (0x20-0x200 = 1x-16x),
  exposure 4 .. vts-8 lines, hard black level, gray-world AWB, a deliberately mild un-calibrated CCM, gamma 2.2. The
  soft ISP of that release reads nothing from the tuning file for the "adjust" stage, so a small patch was written.
- A stand-alone VCM driver (`bu64253`, V4L2 focus 0..1023, runtime PM) and a front-sensor driver (`s5k3t1`,
  582-entry init table, two modes: 4608x3456 and 2304x1728 at 30 fps) were written and **built against the kernel**,
  but their behaviour **on hardware was not verified** (*not confirmed*). The VCM position register format is a guess;
  three alternatives are selectable through a module parameter.
- The phone image carrying an overlay with the rear camera was flashed for tests; full still-photo capture, autofocus
  and colour were still "in progress" at the last status check (25 October). The camera is **not** part of the
  published patch series.

Summary: one sensor delivered a raw frame; a usable camera app, autofocus, the front camera and video recording were
**not achieved**.

---

## 14. Sensors, Bluetooth, USB, other hardware

- **Ambient light, accelerometer and proximity** work through the Qualcomm sensor core (SSC) running on the ADSP:
  `fastrpc` device -> `hexagonrpcd` (serves the SSC registry) -> `libssc` -> `iio-sensor-proxy` (D-Bus
  `net.hadess.SensorProxy`). Confirmed 27 October: the proxy reports light, accelerometer and proximity. They do **not** appear
  under `/sys/bus/iio` (only the PMIC ADC does) - an early audit wrongly concluded that sensors were missing. A
  patched `libssc` (a message type was spamming "proximity" errors, about 3000 lines an hour) is not in this
  repository; a normal package update would revert it. The proxy version used has no gyroscope driver.
  `HasCompass` appeared but compass data was not examined.
- **Bluetooth** (WCN3990 over UART): basic operation confirmed; the controller was initialised twice at boot because the
  default address in the NVM made the device "unconfigured" until a service set the address. Moving the address into
  the DT (`local-bd-address`) was prepared (*not confirmed*).
- **USB**: gadget network works; dual-role/host is enabled in the DT; two small clock/GDSC patches (retention for the
  USB GDSC; re-select the UTMI pipe clock on resume) were carried in the kernel that ran on the phone. OTG use is
  *not fully verified* (see the dock lockup in section 8). Type-C/OTG code was written but not run.
- **Charger and battery**: a new `qcom_pm6150_charger` driver exposes battery and USB supplies (see
  [sleep-and-power.md](sleep-and-power.md)).
- **Vibration motor**: the PMIC haptics driver works through force feedback (used by the alarm helper).
- **Flashlight**: works (constant torch current around 100 mA).
- **Keys**: power and volume keys work.
- **RTC**: reads only (stock behaviour); time comes from NTP.
- **Microphone and loudspeaker**: see [audio.md](audio.md). **Headphone jack and SD card**: not verified.
- **NFC**: this model has no NFC hardware (nothing in the DT or under `/sys/class`).
- **GNSS**: the GPS stack was brought up (a service and XTRA assistance data download timer); a position fix is not
  documented in the sources I used (*not confirmed*). Running GPS continuously cost about 55 mA.
- **Fingerprint reader**: not attempted (not wanted).

---

## 15. User interface: from Plasma Mobile to a Rust shell

The first graphical session was **KDE Plasma Mobile** (KWin on Wayland, greetd for the login). The notes record that
on 25 October the owner decided to move entirely to a custom stack written in Rust with a Pixel-like look, and a large
set of components was written (`shell/`): a smithay-based Wayland compositor (`n9-comp`) with its own GPU path
(`n9-gpu`: EGL/GLES, glyph atlas, shaders; `n9-gfx`: canvas library used by every client), shell, lock screen,
settings, notification daemon, clock, polkit agent, power daemon, session manager, wake-alarm daemon and phone/SMS UIs.
Design points recorded:

- The notification shade is split into two separate sheets - notifications on the left swipe, quick settings on the
  right - each opening in one stage; a volume slider sits under the brightness slider.
- A full-screen redraw of the shade cost about 11 ms on the GPU regardless of GPU frequency, so animations were designed
  to move layers in the compositor instead of repainting.
- Keyboard: behaviour-compatible with KDE's on-screen keyboard (that crate is not in this repository).

State as of the last measurements (3 November): the day-to-day session processes seen in the reports are still the KDE
ones (plasmashell, KWin, kded); the notes say a single combined roll-out of the Rust shell was planned after all
components were done. **I could not confirm from the notes that the Rust shell replaced Plasma on the phone.** See
`docs/screens/` below.

### Screenshots

Captured on 25 October during shell development with sample content (clock, alarms and notification text are test
fixtures). The notes do not say which frames came from the phone and which from a desktop test harness.

| | |
|---|---|
| ![home](screens/home.png) | ![drawer](screens/app-drawer.png) |
| Home screen | App drawer |
| ![search](screens/app-search.png) | ![recents](screens/recents.png) |
| App search | Recent apps |
| ![lock](screens/lock-screen-pin.png) | ![polkit](screens/polkit-dialog.png) |
| Lock screen PIN entry | Authentication dialog |
| ![clock](screens/clock.png) | |
| Clock app | |

UI strings in the screenshots are partly Russian.

---

## 16. What does not work

- Suspend to deep sleep (see [sleep-and-power.md](sleep-and-power.md)).
- Usable camera: autofocus, front camera, video, still-photo workflow.
- VoLTE; SMS never confirmed.
- Headphone jack, headset microphone, SD card, USB OTG as a general feature (not verified).
- Fingerprint (not attempted), NFC (no hardware), gyroscope.
- A reproducible installer: flashing is manual and risky.
- Modem firmware crashes still happen occasionally (hypotheses only); a watchdog hides most effects.
- Battery gauge: percentage is estimated from voltage (no coulomb counter), jumps by up to ten points per step and
  can run 2-3x too fast in mid-scale; full capacity by the counter is about 3300 mAh of 4000 design.

---

## 17. Lessons and traps

- Recheck assumptions: "UFS offline" was a USB card reader; "sensors missing" was the wrong place to look;
  "kernel did not boot" was a phone that had changed Wi-Fi band and address; "compass spam" was the light sensor.
- On this platform a reset without logs is usually a secure-world watchdog: look for the TZ/XPU/SMMU cause, not a Linux
  oops. Keep pstore working.
- Make a measurement protocol before blaming a setting: scripts that bypass the launch path or run through `su` gave
  misleading "wins" twice.
- Never write the boot partitions you cannot restore; keep a restore path that works with buttons only.
- A hot reload of the SoundWire stack or a modem stop during testing can hang the phone: reboot instead.
- Package upgrades revert patched userspace (`libssc`): rebuild after `pacman -Syu`.
- `echo 1` into `state_synced` fails (the kernel compares strictly with `1`); use `printf 1`.
- A fresh `mkfs.btrfs` followed by `mount` without `-t btrfs` can mount the old ext4.
