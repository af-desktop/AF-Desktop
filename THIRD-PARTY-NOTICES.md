# Third-Party Notices

## Project License

**AF-Desktop (AFD)** is distributed under the **GNU General Public License v3.0 only (`GPL-3.0-only`)**. See [LICENSE](LICENSE) for the full license text.

Third-party crates and design references retain their own licenses and copyright notices as listed below.

## Design & Behavior References

- **[AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf)** (MIT): predecessor WPF implementation referenced for taskbar media controls, local/online lyric matching, and platform parity baselines. AF-Desktop is an independent Rust rewrite.
- **[Lyricify-Lyrics-Helper](https://github.com/WXRIW/Lyricify-Lyrics-Helper)** (Apache-2.0): format documentation and KRC/QRC container decryption conventions referenced in `crates/af-lyrics`.
- **[Visage](https://github.com/VitalAudio/visage)** (MIT): 2D rendering pipeline and visual effects reference used to verify `crates/af-render`.

## Direct Rust Dependencies

The following direct external production crates are declared across `apps/*/Cargo.toml` and `crates/*/Cargo.toml` for `x86_64-pc-windows-msvc` (transitive multi-version entries, such as older `windows`/`resvg`/`roxmltree` copies pulled in by `gpui-kit`, are accounted for in the full transitive audit below). Exact locked versions are recorded in [Cargo.lock](Cargo.lock); full dependency graphs can be inspected with `cargo metadata --locked --filter-platform x86_64-pc-windows-msvc` or `cargo tree`.

| Crate | Version | License | Source |
| --- | --- | --- | --- |
| `accesskit` | 0.24.1 | MIT OR Apache-2.0 | https://github.com/AccessKit/accesskit |
| `accesskit_windows` | 0.34.0 | MIT OR Apache-2.0 | https://github.com/AccessKit/accesskit |
| `bytemuck` | 1.25.2 | Zlib OR Apache-2.0 OR MIT | https://github.com/Lokathor/bytemuck |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 | https://github.com/rust-lang/flate2-rs |
| `glyphon` | 0.12.0 | MIT OR Apache-2.0 OR Zlib | https://github.com/grovesNL/glyphon |
| `gpui-kit` | 0.9.1 | Apache-2.0 | https://github.com/longbridge/gpui-kit |
| `image` | 0.25.10 | MIT OR Apache-2.0 | https://github.com/image-rs/image |
| `lyon` | 1.0.19 | MIT OR Apache-2.0 | https://github.com/nical/lyon |
| `raw-window-handle` | 0.6.2 | MIT OR Apache-2.0 OR Zlib | https://github.com/rust-windowing/raw-window-handle |
| `resvg` | 0.46.0 | Apache-2.0 OR MIT | https://github.com/linebender/resvg |
| `roxmltree` | 0.21.2 | MIT OR Apache-2.0 | https://github.com/RazrFalcon/roxmltree |
| `rustfft` | 6.4.1 | MIT OR Apache-2.0 | https://github.com/ejmahler/RustFFT |
| `serde` | 1.0.229 | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_json` | 1.0.154 | MIT OR Apache-2.0 | https://github.com/serde-rs/json |
| `taffy` | 0.15.1 | MIT | https://github.com/DioxusLabs/taffy |
| `tempfile` | 3.27.0 | MIT OR Apache-2.0 | https://github.com/Stebalien/tempfile |
| `tokio` | 1.54.1 | MIT | https://github.com/tokio-rs/tokio |
| `tracing` | 0.1.44 | MIT | https://github.com/tokio-rs/tracing |
| `tracing-subscriber` | 0.3.23 | MIT | https://github.com/tokio-rs/tracing |
| `unicode-script` | 0.5.9 | MIT OR Apache-2.0 | https://github.com/unicode-rs/unicode-script |
| `uuid` | 1.29.2 | Apache-2.0 OR MIT | https://github.com/uuid-rs/uuid |
| `wgpu` | 30.0.1 | MIT OR Apache-2.0 | https://github.com/gfx-rs/wgpu |
| `windows` | 0.62.2 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-collections` | 0.3.2 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-core` | 0.62.2 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-future` | 0.3.2 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |

## Transitive Production Dependency Audit (`x86_64-pc-windows-msvc`)

Full locked production dependency audit (`cargo metadata --locked --filter-platform x86_64-pc-windows-msvc`, excluding dev/test-only crates):

- **Total external production crates**: **520**
- **Missing or `license-file`-only metadata**: **0**
- **Compatibility conclusion**: All **520** external production crates are compatible with **`GPL-3.0-only`** distribution.

### License Expression Summary (520 External Production Crates)

| SPDX License Expression | Crate Count |
| --- | ---: |
| `MIT OR Apache-2.0` (incl. `Apache-2.0 OR MIT`, `MIT/Apache-2.0`, `Apache-2.0/MIT`, `MIT / Apache-2.0`, `Apache-2.0 / MIT`) | 331 |
| `MIT` | 85 |
| `Apache-2.0` | 26 |
| `Unicode-3.0` | 22 |
| `Unlicense OR MIT` (incl. `Unlicense/MIT`) | 10 |
| `MIT OR Apache-2.0 OR Zlib` (incl. `Zlib OR Apache-2.0 OR MIT`, `MIT OR Zlib OR Apache-2.0`) | 13 |
| `BSD-3-Clause` | 8 |
| `BSD-2-Clause` | 4 |
| `Zlib` | 3 |
| `BSD-2-Clause OR Apache-2.0 OR MIT` | 2 |
| `BSD-3-Clause OR Apache-2.0` | 2 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 2 |
| `0BSD` | 2 |
| `0BSD OR MIT OR Apache-2.0` | 1 |
| `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 1 |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 1 |
| `ISC` | 1 |
| `CC0-1.0` | 1 |
| `CC0-1.0 OR Apache-2.0` | 1 |
| `CC0-1.0 OR MIT-0 OR Apache-2.0` | 1 |
| `MPL-2.0` | 1 |
| `Apache-2.0 OR BSL-1.0` | 1 |
| `Apache-2.0 OR GPL-2.0-only` | 1 |

### Specific Weak-Copyleft & Dual-License Elections

- **`option-ext 0.2.0`** (`MPL-2.0`, https://github.com/soc/directories-rs): file-level weak copyleft; linked unmodified with upstream `MPL-2.0` notices retained, which is explicitly compatible with `GPL-3.0-only` under MPL-2.0 Section 3.3.
- **`ryu 1.0.23`** (`Apache-2.0 OR BSL-1.0`, https://github.com/dtolnay/ryu): AF-Desktop elects **`Apache-2.0`** (`GPL-3.0-only` compatible).
- **`self_cell 1.3.0`** (`Apache-2.0 OR GPL-2.0-only`, https://github.com/Voultapher/self_cell): AF-Desktop elects **`Apache-2.0`** (`GPL-3.0-only` compatible; **`GPL-2.0-only` is NOT elected**).

Notes:

- Standard SPDX license texts (MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, MPL-2.0, Unicode-3.0, Zlib) are published in each upstream repository.
- Automated continuous license policy enforcement (e.g. `cargo-deny`) is tracked in [docs/release-checklist.md](docs/release-checklist.md).
