# Licensing overview

| Path | License |
|---|---|
| `kernel/` (patches, device tree, config fragments) | GPL-2.0-only (see `kernel/LICENSE`); patches are derived from the Linux kernel |
| `boot/` (image build script, initramfs) | GPL-2.0 as stated in the file headers (`boot/LICENSE`) |
| `shell/` (Rust crates) | MIT (see `LICENSE`); a few crates list `MIT OR Apache-2.0` in their `Cargo.toml` |
| `shell/n9-shell/assets`, `shell/n9-gfx/assets` | Google Material Icons fonts, Apache-2.0 (`shell/LICENSE-Apache-2.0-MaterialIcons.txt`) |
| `system/` | MIT, except `system/boot-companions` which belongs with `boot/` (GPL-2.0 header where stated) |

The shell crates depend on third-party crates (smithay, zbus, ...) that keep their own licenses; see each `Cargo.lock`.

The on-screen keyboard crate is intentionally **not** included: its behaviour and dimensions were modelled
on KDE's GPL `plasma-keyboard`, and its licensing has not been reviewed for publication.
