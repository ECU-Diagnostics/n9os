# Sleep and power

What was wrong with power on the Meizu Note 9 port, what was found, what was changed, and how each step was checked.
Everything is written as symptom -> cause -> fix -> verification. Confidence tags: *confirmed* (measured on the
phone), *reported* (stated in the notes without raw data here), *not confirmed*, *hypothesis*.

**Honest summary first.**

- Idle power: **fixed in large part** - the root cause (interconnect `sync_state` never completing) was found and
  worked around; DDR stays at 547 MHz instead of 1804 MHz.
- Screen, GPS and background polling drains: found and fixed.
- Charging and battery gauge: working, with limits.
- **Suspend (deep sleep) does not work in practice.** System-wide sleep counters (modem, AOSD, CXSD, DDR low-power
  mode) stayed at zero in the last report (3 November). A sleep inhibitor keeps the phone awake. s2idle was entered at
  times and an alarm-from-sleep helper was verified, but the SoC never reached real power collapse.

---

## 1. Idle drain of 0.8 W: interconnect `sync_state`

### Symptom

With the screen off and nothing running the phone used **200-235 mA (about 0.8 W)**, about 6 % of the battery per
hour, roughly 15 h per charge. Over a logged day: 01 Nov 11:25-21:16, 90 -> 11 %, 9.85 h, average 234 mA; 22:55 -> next day
13:38, 94 -> 2 %, 14.72 h, 210 mA. The current was flat over the clock (196-208 mA at night, 222-252 mA by day), load
0.09-0.19, almost no Wi-Fi traffic, screen almost never on - the phone was doing nothing and still burning 0.8 W.

### Cause

Every boot logs:

```
qnoc-qcs615 interconnect-2: sync_state() pending due to 1dfa000.crypto
soc@0:interconnect@1700000: sync_state() pending due to 1dfa000.crypto
```

How interconnect handoff works:

- At boot the kernel casts a startup vote of `INT_MAX` on every bus (DDR, L3, LLCC, NoC) so nothing starves before its
  driver loads.
- The vote is released by `sync_state()`, which fires only when **every consumer** of the provider has probed.
- The release is per provider group: if one provider is still waiting, the others stay at maximum too.
- The device node `1dfa000.crypto` (the Qualcomm crypto engine, QCE) exists in the device tree, but **no driver was
  built** (`CONFIG_CRYPTO_DEV_QCOM_QCE` was off). The consumer never binds, so `sync_state()` never arrives.

The DDR statistics showed it plainly (`qcom_stats/ddr_stats`):

| DDR frequency | Before the fix (34.5 min from boot) | After the fix (7 min) |
|---|---|---|
| 1804 MHz | the whole time | 0 |
| 1555 MHz | 0 | 21 s (mostly remote-login activity) |
| 1017 MHz | 0 | 7 s |
| 547 MHz | 0 | 401 s (93 %) |

`interconnect_summary` before and after: `ebi` (DDR), `llcc_mc`, `L3`, `snoc`, `display_cfg`, `aggre1`, `gemnoc_sf` all
showed `2147483647` before and `0` (or the real, small voted bandwidth: DDR 6.2 GB/s peak through bwmon, L3 19 GB/s from
CPU votes) afterwards.

### Fix

Write the string `1` into the `state_synced` attribute of the two waiting providers:

```
printf 1 > /sys/bus/platform/devices/<provider>/state_synced
```

The kernel compares strictly with `"1"`; `echo 1` adds a newline and returns `EINVAL`. A small oneshot service
(`n9-icc-sync`) does this **30 s after the "boot finished" marker** appears. Its source is not in this repository (it
lived only on the phone); behaviour:

- wait for the marker file, then 30 s;
- write `1` (no newline) to both providers;
- a **boot-id keyed guard**: if the phone drops within the first 30 minutes after a sync, the next boot skips the sync;
  after two such early crashes in a row the service disables itself and leaves an "off" file. The guard mark is
  cleared in `ExecStopPost` so it also fires when the service fails, and a manual service restart does not count.

The proper permanent fix (not applied in the notes): build `CONFIG_CRYPTO_DEV_QCOM_QCE=m` (in the mainline defconfig it
is a module and `sync_state()` passes by itself) or mark the crypto node disabled in the DT.

### Verification

- Live reset at 13:42, then a reboot with the service enabled: after boot the service reset both providers 32 s after
  start; DDR went 1804 -> 547 MHz; no failed units; no errors in `dmesg`; Wi-Fi stayed up.
- eMMC: 15 minutes of a watcher doing writes and `sync` every 10 s, zero errors (the eMMC has no bus votes in either our
  tree or mainline; the keep-alive buses suffice).
- Wi-Fi: ping to the router every 10 s, no loss.
- Display: turned on for 15 s, the display requested 717 MB/s (peak 800), no underrun errors.
- GPU: bandwidth in the DT is tied to frequencies (3 GB/s at 435 MHz, 7 GB/s at 845 MHz), so it will not starve.
- Charging current rose by 18-20 mA at the moment of the reset (1316 -> 1328 mA at 13:42 and stayed 1328-1330). The gain
  looks small on a charger because USB keeps part of the power domains at nominal level; the real figure must be
  measured on battery (**not measured** after the fix - estimate only).

---

## 2. Screen, GPS and polling drains

### 2.1 Screen never blanked (30 October)

Symptom: after an incoming call the lock screen stayed lit until a button was pressed. Measured: about **575 mA** with the
lock screen lit, big cores at 2016 MHz, versus about **220 mA** with the screen off. On 29 October between 16:20 and
18:02 the current was 500-1300 mA with the chassis at 57 C and the battery fell from 29 % to 2 %, starting right after
a call (circumstantial: the screen state is not logged).

Cause: the power-management profile had `TurnOffDisplayWhenIdle=false` in every profile.

Fix: screen off after 60 s of inactivity (verified by waking it with the button and watching it go dark in about 60 s).
A shorter timeout for the locked state was written but did not take effect.

### 2.2 Display wake-up failure with DPMS

Blanking through DPMS once left the compositor without an output (`Could not find logical output`) and the power button
did not wake it. The workaround is to avoid DPMS and blank only the backlight (a "soft off" that writes backlight 0 and
does not change `bl_power`), or let the shell do it. Never write 0 and `bl_power` together.

### 2.3 GPS always on (31 October)

Symptom: a 300 mA background. The floor was 219 mA with GPS on; after the modem manager crashed at 11:39 GPS dropped out
and the floor became 157 mA, 164 mA, then 214 mA exactly at 21:11:35 when a 12-hour assistance-data timer pulled the GPS
service back in. Worth about **55 mA**.

Fix: GPS removed from autostart; the assistance timer no longer starts it; the tile still toggles it. Not yet verified:
whether assistance data refreshes with GPS off (data were valid for 118 h at the time).

### 2.4 Shade tiles polling scripts (31 October)

Symptom: about 550 process launches per minute with the shade closed, current bursts of 350-500 mA for 13-25 % of the
time. Tiles polled USB mode every 3 s, display scale every 5 s (a display tool plus Python) and GPS every 10 s.

Fix: poll intervals became 60 s (USB mode), 300 s (scale), 300 s (GPS off) / 10 s (GPS on).

Verification on the charger (input pinned at ~1487 mA, so consumption shows as dips in battery current): share of dips
above 120 mA 0.22 -> 0.07; big cores above 768 MHz 0.27 -> 0.10; load 0.4-0.9 -> 0.05-0.27; launches 552 -> 290 per
minute. Average charge current did not change (1295 -> 1294 mA, measured right after a shell restart).

### 2.5 Things measured that gave no difference (30 October)

Within the noise (about +-20 mA): Wi-Fi power save, the sensor proxy, the remote-desktop service, the black-box recorder,
GPU at minimum 290 MHz, cpuidle state 1 on the little cores. Not checked: the modem (data) and deeper cpuidle on the big
cores.

---

## 3. Deep cpuidle

Deep CPU idle states were switched off from 24 October by a small service (`n9-noidle`) as a workaround while random hangs
were being hunted (section 8 of the [porting guide](porting-guide.md#8-stability-the-random-soc-deaths)). The cluster idle
states are described in the DT (cx-ret and llcc-off, copied from the stock lpm levels).

Test on 3 November (on the charger, alternating phases of two minutes, three pairs): "only WFI" vs "state1 and state2
allowed":

| Phase | Charge current, mA |
|---|---|
| WFI only (as shipped) | 1337, 1333, 1326 |
| state1/state2 allowed | 1353, 1348, 1343 |

About **+17 mA**, no failures; cpu0's state2 entries grew from 873 to 35423. The gain was judged too small to risk
re-enabling, so deep idle stays off.

---

## 4. Suspend

### Status (3 November, last report)

- The kernel offers `mem_sleep = [s2idle]` only (states: freeze, mem, disk). The PMIC RTC exists with a wake alarm.
- On the test image no sleep had ever been counted in `suspend_stats` (all zero) on 25 October.
- The final report lists the whole-system sleep counters **zero**: modem, AOSD, CXSD and DDR low-power mode never entered.
  The phone has not gone into a real sleep.
- `CONFIG_PM_DEBUG` was not in the E2 kernel, so the staged `pm_test` procedure (freezer/devices/platform/core) could
  not be run; the plan was either to add a debug fragment or to go straight to a 10 s s2idle test with an RTC wake and
  a USB-gadget rebind/reboot safety net.

### What was done

- Kernel: two patches carried in the image that ran on the phone - retention for the USB GDSC in the global clock
  controller, and re-selecting the UTMI pipe clock in dwc3-qcom on resume (the USB controller used to come back dead).
  Earlier work included an `rpmhpd` sync timeout and CQE parameter variants (drafted, not kept).
- **Alarm from sleep** (`n9-wakerd`, in `system/units/n9-wakerd/` and `shell/n9-wakerd/`): a D-Bus service
  (`org.n9.WakeAlarm1`) that arms the RTC wake alarm and vibrates through force feedback. Reported working from sleep.
- **Modem after resume**: after sleep the modem went to *disabled*. Two workarounds were added: a ModemManager drop-in
  running with `--test-quick-suspend-resume` plus a "modem enable" step, and a `system-sleep` hook that re-enables the
  modem.

### Why the phone is kept awake

On 29 October at about 01:50 the desktop power manager put the phone to sleep. ModemManager crashed with an assertion
(`count_bearers`) right after, and Wi-Fi was gone for 24 minutes. A **sleep inhibitor** service (`n9-no-sleep`, "block")
now keeps the phone awake. Two exceptions remain: when the battery is low the power daemon (`upowerd`) suspends the
phone regardless (29 Oct 18:02, 30 Oct 11:39, 31 Oct 04:09 and 2 Nov 13:39 at 2-3 % charge - the phone then ran flat
in sleep and was charged from a cable). It is a battery protection and was left as is. ModemManager crashed on every
sleep in that period.

### Ways to test sleep safely (from the notes)

Use `systemd-run --on-active=N systemctl suspend` (a detached `nohup` inside a remote shell gets killed); watch the
counters in `qcom_stats`; a restart of ModemManager is not allowed from automated scripts.

### Update, 5 December 2026

- **Clock controllers never synced.** `gcc` and `gpucc` waited forever for `sync_state` because their consumer
  `506d000.gmu` (`qcom,adreno-rgmu`) never binds a driver of its own - the GPU driver uses it directly. Until
  `sync_state`, every power domain the bootloader left on stays on (for example the unused UFS GDSC, holding a CX vote).
  Adding `fw_devlink.sync_state=timeout` to the kernel command line makes the kernel force it after the deferred-probe
  timeout (seen at about 23 s). `pd_ignore_unused` was dropped from the command line; `clk_ignore_unused` is still there.
- **Wi-Fi power save is not the blocker**: a sleep test with it on gave the same result, and the ath10k connection is torn
  down over suspend anyway (no WoWLAN).
- **Per-subsystem counters** are available in `/sys/kernel/debug/qcom_stats` (the driver is built in). They show the
  **modem sleeping** through suspend (177 s of a 180 s test), but the **ADSP not sleeping at all after about 14.6 s of
  boot**. AOSD/CXSD/DDR are still zero.
- One ADSP-side holder was a debugging option: `soundwire_qcom keepalive=1` kept both SoundWire controllers, and through
  device links the RX/TX/VA macros, runtime-active forever. With `keepalive=0` they suspend and playback still works.
  The ADSP still stays awake, though; ruled out so far: PipeWire, iio-sensor-proxy, both hexagonrpcd protection domains,
  the LPASS clocks (the ADSP slept with them on between 10.5 and 14.6 s). **Open.**
- **Auto-suspend is now on** (`system/units/n9-sleep/`): `n9-autosleep` suspends after 60 s of screen-off when no audio
  is playing and no one holds a block inhibitor, and asks the power daemon to wake the screen after a power-key wake;
  `n9-deepidle` re-enables cpuidle state1/2 after boot, with a crash guard (two unclean resets while armed switch it
  off). `n9-no-sleep` was retired: ModemManager is disabled on this build, Wi-Fi reconnects after resume, and the
  watchdog kills after resume did not recur with deep idle on. Power key wakes the phone, the screen comes on.
  The real sleep current is not measured yet.

### Update, 7 December 2026: the SoC reaches CX shutdown in suspend

Two things were keeping the SoC out of deep sleep, and neither was the ADSP:

- **The USB controller never runtime-suspended.** `a600000.usb` (`dwc3-qcom`) has `power/control=on` by default, so with
  no cable attached it stayed active and held `usb30_prim_gdsc` and the `gcc_usb30_*` / `gcc_aggre_usb3_prim_axi` clocks -
  enough to keep CX up. With `power/control=auto` (udev rule `system/udev/91-n9-usb-autosuspend.rules`) the controller
  suspends about 5 s after boot or unplug. A 60 s `rtcwake` suspend on battery then shows, in
  `/sys/kernel/debug/qcom_stats`: **CXSD 58 s, DDR 58 s**, the ADSP and the modem asleep, the CPU cluster domain in its
  deepest state. AOSD is still zero. Measure this on battery only: with a cable plugged in, USB is legitimately active.
- **The deep-idle guard had switched deep idle off by mistake.** `n9-deepidle` counted a manual reboot and a
  battery-empty shutdown as two crashes and disabled cpuidle state1/2 for good; with only WFI available, s2idle cannot
  power the cluster down. The guard now counts a reset only if the boot died inside a short liveness window after deep
  idle was armed or after a resume, and never when the phone comes back with an empty battery.

An earlier test that stopped the ADSP remoteproc during suspend was run with a cable attached and deep idle off, so
it proved nothing. Stopping and restarting the ADSP remoteproc itself is safe on this kernel.

Two more things were needed after that:

- **The sensor daemons stopped before every suspend.** The packaged `hexagonrpcd-adsp-rootpd` and
  `hexagonrpcd-adsp-sensorspd` units carry `Conflicts=suspend.target`, so systemd stopped them on the way into sleep,
  and the ADSP stayed awake and held CX. Copies of the units without that dependency, plus a `system-sleep` hook that
  restarts them on resume, are in `system/units/n9-hexagonrpcd/`. The first suspend after boot still does not reach
  CXSD; the second and later ones do.
- **Measuring.** The PMIC QG keeps an 8-entry FIFO of battery voltage and current (`qg_base + 0x90` and `+ 0xa0`), each
  entry averaged over about 75 s, and fills it during suspend too. `n9-autosleep` now logs it on every resume.

Night of 7-8 December on battery: an 18.5 h suspend at a flat **15 mA** (about 0.4 %/h, CXSD for the whole night).
The first suspend after boot, which does not reach CXSD, draws 34 mA. Awake with the screen off: about 76 mA.

---

## 5. Charging and the battery gauge

### Driver

`qcom_pm6150_charger` (patches 0036-0039; binding in 0036) exposes two power supplies, `pm6150-battery` and `pm6150-usb`.
Charging itself is run by the PMIC with the bootloader's settings: 4.40 V float, 2 A fast-charge current, 1.5 A input
limit, JEITA windows, die-temperature protection, 384-minute safety timer (registers read, not changed).

Checks on 24 October:

- Charging reading: `Charging`, 98-99 %, 4.40 V, +0.2 A, 33.9-35.0 C (stock Android showed 100 % at 34 C).
- Cable removal emulated in software: `online` 1 -> 0, `Discharging`, current -0.18 A; the input came back on its own.
- Thermal stops (driver logic): connector >= 70 C disconnects the input; battery >= 55 C or <= -2 C pauses charging.
- Thermal zones `xo`, `sdm`, `conn` and the battery NTC (patch 0035) are readable.
- Physical cable pulling and rise of percentage while charging from a low level were **not** tested at that time.

### Reported behaviour worth knowing

- upower can say "discharging" while the status says `Charging`. That is correct: on a 500 mA USB port (an SDP port) the
  phone under load (a camera application at 88 % CPU) drew 0.7-0.9 A, more than the input supplied, so the battery really
  did discharge. Charge from a wall charger (1.5 A input) and close heavy apps.
- The driver does not report `charge_now`/`charge_full` (only design values), so upower shows 0 Wh and no time estimate.
  A patch adding `charge_full` (= design) and `charge_now` (= capacity x design / 100) was written and built; it was
  **not tested on hardware**.
- Until 8 December the fuel gauge percentage was computed from voltage only (open-circuit voltage corrected by current
  x resistance with five temperature tables from the stock configuration, 4000 mAh design capacity). After a wake-up
  it dropped 4-5 points within a minute and the monotonic rule kept the dip. `kernel/patches-live/08-pm6150-coulomb-counter.patch`
  replaces that with a coulomb counter: the mean of the QG FIFO current is integrated over boottime (so suspend is
  counted), the voltage only seeds the count, pulls it a quarter of the way after at least 10 min at rest off USB, and
  takes over near empty (below about 3.58 V, at most 1 % per poll). `charge_now` and `charge_full` are reported.
  Earlier notes: without a counter the percentage wandered under load. Measured: a unit of percentage corresponds to between 2 and
  159 mAh; mid-scale it falls 2-3x faster than the real current implies, at the end slower; full capacity by the counter
  is about 3300 mAh of 4000.
- The PMIC RTC is read-only (stock behaviour); keep time with NTP.

---

## 6. Where the remaining power goes

After the fixes the leftover floor was not re-measured on battery. The notes' estimate: about 200 mA, 6 %/h, about 16 h on
a charge. Items measured as costly: continuous GPS (55 mA), a lit screen (575 mA), the trace with software ECC under
network load (big core nearly saturated), 200 wake-ups per second of a remote-desktop daemon (0.17 % of a core; no
battery difference found), the sensor proxy (about 15 % of idle CPU; stopping it fully made no visible battery
difference).

---

## 7. Checklist for someone reproducing this

1. Check `dmesg | grep sync_state` for providers pending on a device with no driver. Either build the driver or write
   `1` to `state_synced`.
2. Watch `qcom_stats/ddr_stats` and `interconnect_summary` to see whether DDR sits at its maximum.
3. Make the screen blank (not through DPMS) and poll nothing frequently in the shell.
4. Turn GPS off when not used.
5. Do not allow suspend until the modem survives it; keep an inhibitor.
6. Measure on battery without the cable: USB holds some rails at nominal and hides gains.
