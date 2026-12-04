# Kernel patches

`kernel/patches/` is a `git format-patch` series (49 patches) on top of linux-next tag `next-20261023`
(commit `20a33c6b6`). It adds the board DT (`sm6150-meizu-m1923*.dts[i]`), the panel and touch drivers, a
FourSemi FS1603 amplifier driver, SM6150 LPASS LPI pinctrl, a PM6150 charger/fuel-gauge monitor and assorted
fixes for DPU, SMMU, pd-mapper and the LPASS macros. `kernel/dts/` holds the final DT files for convenience and
`kernel/config/meizu-m1923.config` is the config fragment (merge on top of `defconfig`).

`kernel/patches-live/` collects later fixes that were running on the phone but were never folded into the series.
Author names in the patches were normalised for publication.
