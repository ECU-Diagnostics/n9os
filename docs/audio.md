# Audio bring-up

How sound was made to work on the Meizu Note 9 (SM6150) with a mainline kernel: loudspeaker, microphone, earpiece with
two-way voice calls through the modem, and video with sound in a browser. Each section is symptom -> cause -> fix -> how
it was checked. Confidence tags: *confirmed* (heard or measured on the phone), *reported* (stated in the notes),
*not confirmed*, *hypothesis*.

## Hardware path

```
 apps -> PipeWire -> ALSA (q6asm / q6afe PCMs) -> APR/GLINK -> ADSP (Q6) -> LPASS
                                                         |-> RX/TX/VA macros -> SoundWire -> WCD9375 codec -> earpiece / headphone
                                                         |-> speaker amplifier FourSemi FS1603 -> loudspeaker
 voice calls: modem (MPSS) <-> ADSP voice services (q6voice) <-> codec
```

Pieces in the patch series: SM6150 LPASS LPI pinctrl (0013, 0014), FS1603 amplifier binding and driver (0015, 0016),
sound card entry (0017, based on the SM8250 machine driver), board audio DT (0018), LPASS clock tweaks (0034), the
LPASS macro resume guard (0033). Everything below the DSP depends on the ADSP booting (the SHM-bridge fix, patch 0012,
see the [porting guide](porting-guide.md#5-remoteprocs-adsp-cdsp-modem)) and on `pd-mapper` knowing the SoC.

---

## 1. The DSP will not boot / the card does not appear

- Symptom: `qcom_q6v5_pas ... error -22 initializing firmware` for the ADSP.
- Cause: SM6150's TrustZone claims SHM-bridge support but cannot use it for `pas_init_image`.
- Fix: patch 0012 (disable the SHM bridge for SM6150).
- Result: `adsp running` at boot, QRTR lists its services. *confirmed*.
- A second boot-time dependency: the protection-domain mapper needs a domain table; the ABL rewrites the root compatible
  string (section 2.1 of the porting guide), so a `qcom,sm6150` entry pointing at the QCS615 domains was added
  (live patch `07-pd-mapper`).

## 2. Hangs when the DSP refuses a macro clock (secure watchdog)

- Symptom: random board resets while the sound stack loaded. The ADSP refused the VA core clock (AFE returned
  `EBADPARAM`, hardware votes `EUNSUPPORTED`).
- Cause: the LPASS macro resume handlers ignored the failed clock enable (`pm_clk_resume()` only logs) and went on to
  sync registers while the macro clock was off; an unclocked LPASS register access hangs the bus and the secure side
  resets the board.
- Fix: patch 0033 - a helper checks that `mclk` (and `npl` if present) are really on, and the resume fails with `-EIO`.
  A failing first resume makes probe fail cleanly instead of killing the SoC.

## 3. The audio storm (PipeWire at 94 % CPU)

- Symptom (24 October): playback produced a storm of errors in the kernel log and PipeWire used about 94 % of a core.
- Cause: in `q6asm-dai`, after a re-prepare (for example after an xrun) `queue_ptr` was not reset to the application pointer,
  and a write that returned `-EBUSY` (GLINK busy) was not retried, while `q6asm_write_async()` advanced the DSP buffer
  pointer even when the send failed, so the queue and the DSP fell out of step (the exact failure chain is inferred from
  the patch, not traced separately).
- Fix (live patches `0001-q6asm-dai-ack.diff`, `0002-q6asm-ack-retry.diff`): reset `queue_ptr` from
  `runtime->control->appl_ptr` after prepare; on `DATA_WRITE_DONE` push the periods that a busy GLINK had pushed back;
  do not advance the DSP buffer on a failed send. The patched module went in the `updates/` modules directory first.
- Result: playback quiet, CPU normal. *confirmed*.

## 4. Underruns: the DSP only returns a period if the next one is queued

- Symptom: the DSP delivered no period events unless a further buffer was already queued.
- Cause: the DSP completes a period only when another is already queued behind it.
- Fix: a PipeWire node with a larger **headroom of 2880 frames** for the speaker (in the PipeWire/WirePlumber config for
  the sink). *confirmed* by glitch-free video playback.

## 5. Video with sound in a browser

- Result 24 October about 16:30: web video plays with sound. *confirmed*.
- Last obstacle was not audio at all: the browser was reaching the network through a proxy variable inherited from a
  desktop session (it pointed at another machine). The profile script that set it was removed.

## 6. Microphone

The most intricate part: the microphone path went through four separate bugs.

1. **SoundWire frame shape.** When the SoundWire master switched banks it used the cached `cols_index` from the
   enumeration frame (50x2) while the core programs the slave's frame control from `bus->params`. After the first stream
   bank switch the codec slave lost sync. Fix: `pre_bank_switch` takes the column/row indices from `bus->params` (live
   patch `03b-soundwire-pre-bank`). This was the fix that finally made the microphone work (24 October 23:40, "microphone
   alive").
2. **Codec reset held low by a pin state.** The codec node had a `sleep` pinctrl state that drove the WCD937x `reset_n`
   (GPIO 24 on the LPASS TLMM) low. ASoC selects the sleep state of every inactive component right after
   `snd_card_register()`, so right after the "Headset Jack" input line both SoundWire slaves dropped off at the same time -
   the codec was physically held in reset. Upstream's reference board has no output level there. Source-level analysis
   showed the same call also runs after every PCM close, so without a fix the codec would be reset after every playback
   or capture. Two forms of fix: a module parameter in `wcd937x` (`pin_sleep_guard=1` by default) that ignores that state
   (running on the phone), and a DT patch removing the `output-low` / `pinctrl-1` binding for the next build. (The final
   series in `kernel/patches/` carries the board audio DT; check `kernel/dts/` for the state of that node.)
3. **TX high-pass-filter hold.** The vendor bolero TX macro sends a "TX channel hold clear" event about 300 ms after the
   decimator starts, which releases the analog TX HPF hold (ANA_TX_CH2 bit 6 = AMIC1, bit 5 = AMIC2, ANA_TX_CH3_HPF bit 6
   = AMIC3). Mainline never does this, so the ADCs stayed held. Live patch `04b-wcd937x-n9-tx-hpf-hold` does it from
   the codec after a delay (module parameter `n9_hold_ms`, default 300; 0 disables).
4. **TX macro bring-up.** Patches `05-tx-macro` and `28-rx-macro` add logging of mclk, SoundWire clock, runtime PM and DAPM
   steps (debug traces left in the live patches, parameter `dbg`).

Evidence: recordings through the three analog microphones and through PipeWire (24 October) with a non-zero RMS
(`pw-record` RMS ~3689 in one check). Main microphone is AMIC1/AMIC3; the headset microphone (AMIC2) reads about zero
without a headset; **DMIC is absent on this board** (the `dmic` DT entries are missing).

Warning: a hot reload of the SoundWire stack crashes the phone. Reboot instead.

## 7. Loudspeaker

- FourSemi FS1603 amplifier: a new driver (0015/0016) controlled from the card. The speaker loop test (speaker -> mic,
  1 kHz) read -39 dBFS cleanly; the owner heard the call sound "excellent". *confirmed*.
- The speaker is exposed as a **static PipeWire sink** (`n9-speaker`, using `hw:0,1`, headroom 2880), not through the
  normal ACP/UCM profile; the microphone as a static source (`n9-mic`, `hw:0,2`). A script runs at boot and again when
  PipeWire starts to select the UCM verb HiFi and enable "Speaker" and "Mic" and set a volume control to 230.
- Why static: the ACP probe on 24 October broke routing and PCM (-61, the codec dropping off - causes 2 above and
  the SoundWire frame problem); the card was therefore disabled in WirePlumber. By the time the causes were fixed the
  static setup was working and a switch to UCM was staged but not adopted in the notes (*not confirmed* afterwards).

## 8. UCM profile (prepared, not confirmed live)

A UCM2 set for `Meizu-Note9` exists in the notes: verbs HiFi and VoiceCall; devices Speaker, Earpiece, Headphones, Handset
Mic, Headset Mic; mixer element names without the " Volume" suffix for PipeWire (`Speaker Amp Digital`, `RX_RX0 Digital`,
virtual `HP Digital`, `TX_DEC0`); a virtual headphone volume built from `RX_RX0` and `RX_RX1` because the stock `HP Volume`
(from the inverted `HPHL/HPHR` controls) has a scale of only about 1.4 dB with 0.07 dB steps. A second pass corrected PCM
numbers after the kernel changed (0 VoiceMMode1, 1 MultiMedia1 = speaker, 2 MultiMedia2 = microphone, 3 MultiMedia3 =
earpiece/headphones). The files were checked with the alsa-lib parser and never applied to the phone in the notes; they
are not in this repository.

## 9. Voice calls

- The DSP voice path is built into the kernel (`q6voice`, `q6cvp`, `q6cvs`, `q6mvm`; PCM "VoiceMMode1").
- A small call-audio daemon (`n9-callaudiod`, a user service) switches the mixer routes and levels when a call starts.
- Default route is the earpiece with its amplifier level tuned by ear; a loudspeaker route also exists.
- Result 25 October (about midnight): incoming and outgoing calls with two-way audio, heard well by the owner.
  *confirmed*. VoLTE is not available (circuit-switched fallback). Call quality over many calls and dialler scenarios
  were not systematically tested; after 31 October no SIM was present, so no calls were re-tested.

## 10. Headphone jack

- A `Headset Jack` input device appears and the headset-detection block starts; the log has
  `missing qcom,mbhc-buttons-vthreshold-microvolt`.
- Before the codec reset fix, plugging a headset crashed the codec (`HPHL/HPHR` returned `EPERM` after SoundWire went
  unattached).
- Nobody plugged headphones into the fixed build. **Not confirmed.** To do: add the MBHC thresholds from the stock
  device tree and test with a headset present.

## 11. Boot-time ordering

- The audio setup script originally loaded 23 modules with 0.2 s pauses (4.6 s). A staged version used 5 pauses (1 s) and
  waited for the golden-core marker, the ADSP, the pd-mapper module, the modem and finally the PCM device node.
- `rmtfs` and `tqftpserv` ran early (after udev, before NetworkManager), with modem recovery/coredump disabled
  before the modem starts.
- PipeWire, PipeWire-Pulse and WirePlumber wait for the PCM device node before starting.
- A WirePlumber setting without libcamera saved about 42 MB.

## 12. Limitations at the time of writing

- No automatic switching between speaker, earpiece and headphones outside calls.
- Headphone jack and headset microphone untested.
- Volume steps and loudness are tuned by ear only; no noise suppression.
- The audio fixes live in the "live patches" folder as a record of what was needed and may need to be rebased; they were not
  all folded into the 49-patch series.
