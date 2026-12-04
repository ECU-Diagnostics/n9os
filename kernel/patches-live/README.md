# Live-kernel patches (reference)

Fixes that were running on the phone but are **not** part of the 49-patch series in `../patches/`
(they were made against intermediate trees, so they may need rebasing):

- `0001-net-qrtr-ns-*`, `0002-ath10k-coredump-*` - modem restart / reboot-oops fixes
- `0001/0002-q6asm-*` - q6asm DSP queue handling (audio storm fix)
- `03a/03b-soundwire-*`, `04*-wcd937x-*`, `05-tx-macro`, `28-rx-macro` - microphone / codec fixes
- `07-pd-mapper` - protection-domain mapper domains for SM6150

Treat them as a record of what was needed, not as a ready-to-apply series.
