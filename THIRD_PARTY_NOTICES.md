# Third-party components
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

See [Merula license scope](LICENSING.md) and [modifications](MODIFICATIONS.md). The root Apache-2.0 license covers original Native Spatial Pipe code and documentation. It does not relicense third-party code, license texts, or the upstream-derived ROAR patches.

| Component | Pinned source | Applicable notices |
|---|---|---|
| MinHook | [TsudaKageyu/minhook](https://github.com/TsudaKageyu/minhook), `c3fcafdc10146beb5919319d0683e44e3c30d537` | [Full upstream license](licenses/MinHook-LICENSE.txt), including its bundled disassembler notices |
| ROAR 1.2.1 | [AOMediaCodec/roar](https://github.com/AOMediaCodec/roar/tree/9db9db327af0e578e0098fa4176cdb98f34b90bb), `9db9db327af0e578e0098fa4176cdb98f34b90bb` | [LICENSE](licenses/ROAR-LICENSE) and [PATENTS](licenses/ROAR-PATENTS) |
| Sora | [Fontsource Variable 6.0.0](https://www.npmjs.com/package/@fontsource-variable/sora/v/6.0.0) | [SIL Open Font License 1.1](modules/visualization-frontend/assets/fonts/sora-OFL.txt) |
| DM Sans | [Fontsource Variable 6.0.0](https://www.npmjs.com/package/@fontsource-variable/dm-sans/v/6.0.0) | [SIL Open Font License 1.1](modules/visualization-frontend/assets/fonts/dm-sans-OFL.txt) |
| Geist Mono | [Fontsource Variable 6.0.0](https://www.npmjs.com/package/@fontsource-variable/geist-mono/v/6.0.0) | [SIL Open Font License 1.1](modules/visualization-frontend/assets/fonts/geist-mono-OFL.txt) |
| Merula Han UI | Subset of [Noto Sans SC](https://github.com/google/fonts/tree/main/ofl/notosanssc) 2.004 | [SIL Open Font License 1.1](modules/visualization-frontend/assets/fonts/merula-han-ui-OFL.txt) |
| Merula Han Motion | Subset of [Smiley Sans (得意黑)](https://github.com/atelier-anchor/smiley-sans/releases/tag/v2.0.1) 2.0.1 | [SIL Open Font License 1.1](modules/visualization-frontend/assets/fonts/merula-han-motion-OFL.txt) |

Merula adapted its earlier [ROAR 1.1 host changes](modules/croksor/patches/roar-1.1-validated.patch) to the public 1.2.1 sources and developed [seven OLR patches](modules/croksor/patches/README.md) for this build. [RoarSource.ps1](modules/croksor/RoarSource.ps1) defines their order. The 1.1 patch remains for historical reference. The patches and the modified sources in `work/roar-product-1.2.1` retain ROAR's copyright notices, license and separate patent terms.

ROAR's copyright license expressly excludes a patent grant; its separate PATENTS file provides the AOM Patent License 1.0 subject to its own terms and scope. Apache-2.0 for this project's contributions does not replace those terms or grant third-party patent rights.

Cargo.lock files pin direct and transitive Rust dependencies. Their own licenses remain applicable. Merula binary archives carry the registry cache notice inventory under notices/cargo-dependencies.json and the collected license files under notices/cargo and notices/llvm-mingw. The cache can include versions outside the linked build. Check crates without standalone notice files against their source, plus all bundled runtime libraries, before publication.

The [frontend font inventory](modules/visualization-frontend/assets/README.md#merula-artwork-and-local-type) records the packaged subsets. Merula distributes Sora, DM Sans and Geist Mono as supplied by Fontsource. [Build-UiFonts.py](tools/Build-UiFonts.py) verifies the source files and licenses, subsets and renames the two Chinese fonts, and retains the upstream copyright and license records. The modified fonts remain under the SIL Open Font License 1.1. Binary archives include all five notices beside the WOFF2 files under `build/nsp-product/web/assets/fonts/`.

Windows binaries, proprietary audio codecs, game audio and Wwise projects are not distributed in the public source branch. The source includes GPL-scoped ASIO SDK headers under modules/audio-backends/third_party/asio, with their original license.

## Bundled Inferno Windows integration

`modules/inferno-windows` contains the NSP-specific Windows source snapshot of Inferno, derived from lumifaza/inferno and BestGreed/inferno-windows. See its `NSP-INTEGRATION.md` and `NSP-SOURCE-MANIFEST.json` for origin revisions, local modifications and flattened dependency provenance. Inferno declares GPL-3.0-or-later OR AGPL-3.0-or-later; original license texts are retained under `inferno_aoip`. The root Apache license does not cover this source. Nested dependencies retain their own licenses, including MIT for the patched netdev crate. For Merula's linked Croksor build, we select GPLv3 under the Inferno dual grant.

## Final Spatial Audio integration

The FSA source under `modules/fsa-integration` derives from BestGreed/Final_Spatial_Audio revision `decba9b` and retains its own Unlicense in that directory. The six FSA icons are excluded from the Merula tree and release archives. See the [original artwork restriction](modules/fsa-integration/native/assets/LICENSE.txt). The root Apache license does not override these notices or grant rights in third-party marks.

## Spatial ASIO / LIRA and ASIO device integration

Source by hikari-taritsu (rmj), preserved from 0.2.7-preview.14 and adapted into modules/audio-backends. See its LICENSING.md, source-manifest.json, upstream notices and third_party license files. LIRA retains Apache-2.0; ASIO device code/SDK retain their GPL-3.0-only scope. libsamplerate coefficients retain their own license and ORIGIN. The full desktop/installer project is excluded. Root Apache terms do not replace these licenses.

## Binaural rendering

The bundled H7 measurement comes from the University of York's SADIE II Database v2-2, copyright 2018 The University of York, Apache-2.0. See the [data attribution and transformations](modules/binaural-renderer/data/NOTICE-SADIE.md), [Rust dependency notices](modules/binaural-renderer/data/NOTICE-RUST.md) and [ISC terms for the SAF distance-variation coefficients](modules/binaural-renderer/data/LICENSE-SAF-DVF.txt). The HUTUBS and room responses used for separate local evaluations are excluded from both archives.

## FreeSurround, KissFFT and Media Foundation

The FreeSurround adapter and modified Kodi decoder use GPL-3.0-or-later. See [GPLv3](modules/freesurround/vendor/LICENSE.md) and [KissFFT](modules/freesurround/vendor/kissfft/COPYING). Merula distributes the combined application under GPLv3.

The Media Foundation integration includes locally modified Harletty bridge and E-AC-3 sources. See the [component terms](modules/media-foundation/LICENSING.md) and [provenance](modules/media-foundation/decoder/vendor/ORIGINS.json). The upstream licenses and copyright notices remain applicable.
