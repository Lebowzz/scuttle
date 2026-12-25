# Third-party notices

Scuttle's own license is in [LICENSE](LICENSE). This file covers only third-party components. The released
executables (`scuttle.exe`, `scut.exe`, and `Scuttle-Setup.exe`, which embeds both) also contain third-party code and
fonts. These remain under their own licenses, listed below. All of them are permissive. None of them adds copyleft
obligations to Scuttle.

The full license text and copyright notices of each crate are in its source package on [crates.io](https://crates.io)
(`LICENSE*` / `COPYING` files) and in its repository.

## Bundled fonts

egui's default fonts are compiled into `scuttle.exe` through the `epaint_default_fonts` crate. Scuttle prefers the
Windows system fonts (Segoe UI, Consolas, Segoe UI Symbol). It loads them from `C:\Windows\Fonts` at runtime and does
not ship them.

| Font | Copyright | License |
| --- | --- | --- |
| Ubuntu Light | Copyright 2011 Canonical Ltd. | Ubuntu Font Licence 1.0 |
| Hack Regular | Copyright 2018 Source Foundry Authors; based on Bitstream Vera Sans Mono, Copyright (c) 2003 Bitstream, Inc. ("Bitstream" and "Vera" are reserved font names); DejaVu changes are in the public domain | MIT and Bitstream Vera License |
| egui-icons (subset of emoji-icon-font) | Copyright (c) 2014 John Slegers | MIT |
| emoji-icon-font (Linux only) | Copyright (c) 2014 John Slegers | MIT |
| Noto Emoji Regular (Linux only) | Copyright 2013 Google Inc. | SIL Open Font License 1.1 |

The license texts are in the `fonts/` directory of
[epaint_default_fonts](https://github.com/emilk/egui/tree/main/crates/epaint_default_fonts/fonts).

## Rust crates

These crates are compiled into the executables. They are the normal, non-proc-macro dependencies for
`x86_64-pc-windows-gnu`, as resolved by `Cargo.lock` for Scuttle 0.2.0. The installer crate has no dependencies of its
own. Where a crate offers a choice of licenses, its MIT or Apache-2.0 option is used.

**MIT OR Apache-2.0** (93): accesskit, ahash, anyhow, arboard, arrayvec, atomic-waker, base64, bitflags, cfg-if,
color, concurrent-queue, crc32fast, crossbeam-utils, downcast-rs, ecolor, eframe, egui, egui-winit, egui_commonmark,
egui_commonmark_backend, egui_extras, egui_glow, either, emath, enum-map, epaint, euclid, fastrand, fdeflate,
fearless_simd, flate2, font-types, futures-io, guillotiere, hashbrown, home, image, itertools, itoa, kurbo,
lazy_static, libc, linebender_resource_handle, lock_api, log, miow, nohash-hasher, num-traits, once_cell, parking_lot,
parking_lot_core, peniko, pin-project-lite, piper, png, polling, polycool, profiling, read-fonts, regex-automata,
regex-syntax, scopeguard, serde, serde_core, serde_json, shared_library, shell-words, skrifa, smallvec, smol_str,
stable_deref_trait, static_assertions, thiserror, unicase, unicode-segmentation, unicode-width, uuid, vello_common,
vello_cpu, vte, web-time, winapi, winapi-x86_64-pc-windows-gnu, windows-link, windows-sys, windows-targets,
windows_x86_64_gnu (count includes multiple versions of some crates)

**MIT OR Apache-2.0 OR Zlib / 0BSD / BSD-2-Clause** (8): adler2, bytemuck, cursor-icon, glow, miniz_oxide,
raw-window-handle, zerocopy

**MIT** (11): filedescriptor, glutin-winit, harfrust, nix, portable-pty, pulldown-cmark, simd-adler32, tracing,
tracing-core, winreg, zmij

**Apache-2.0** (6): alacritty_terminal, glutin, glutin_egl_sys, glutin_wgl_sys, unicode-general-category, winit

**Apache-2.0 AND MIT** (1): dpi

**Unlicense OR MIT** (3): aho-corasick, byteorder-lite, memchr

**BSD-3-Clause OR Apache-2.0** (2): moxcms, pxfm

**BSD-2-Clause OR Apache-2.0** (1): serial2

**Apache-2.0 OR GPL-2.0-only** (1): self_cell (used under Apache-2.0)

**BSL-1.0** (2): clipboard-win, error-code

**ISC** (1): libloading

**Zlib** (1): foldhash

**Unicode-3.0** (3): yoke, zerofrom, and unicode-properties (MIT OR Apache-2.0 AND Unicode-3.0). Contains Unicode data,
Copyright (c) 1991-2024 Unicode, Inc.

**(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0** (1): epaint_default_fonts (fonts above; the OFL-1.1 font,
Noto Emoji, is only in the Linux binary)

**Linux only.** The Linux binary leaves out the Windows crates above and adds those that talk to X11 and Wayland. Its
download carries the full list with licenses, `CRATES.txt`, written by `tools/linux/package.sh`.

## Toolchain runtime

The Rust standard library (MIT OR Apache-2.0, with Unicode-3.0 data) is linked into every executable. So are parts of
the GCC and MinGW-w64 runtime (libgcc under the GCC Runtime Library Exception; the MinGW-w64 CRT under
permissive/public-domain terms). The GCC Runtime Library Exception allows this without imposing GPL terms on Scuttle.

## Regenerating this list

After changing dependencies, list the compiled crates and their licenses with:

```sh
cargo tree -e normal --target x86_64-pc-windows-gnu --prefix none --format "{p} {l}"
```

Leave out proc-macro crates (marked `(proc-macro)`) and crates only they depend on (`syn`, `quote`, `proc-macro2`, ...),
since they run at compile time and are not in the executables.
