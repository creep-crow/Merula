# Merula licensing
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

Merula is an independent derivative of [BestGreed/NativeSpatialPipe](https://github.com/BestGreed/NativeSpatialPipe/tree/5979c2d644144183946107754ad9e5271696560d). It is provided without warranty to the extent permitted by law.

The combined application in the standard Windows build includes GPL-covered code. We distribute this combination under **GNU GPL version 3** ([COPYING](COPYING)). This includes the build with the GPL-3.0-only ASIO integration. The original grants on individual files and independent works remain in force. The [Apache License 2.0](LICENSE) at the repository root continues to cover original NSP code and documentation under that license. Merula modifications to those files are available under Apache-2.0. Modifications to separately licensed components follow their applicable terms. Preserve file headers and upstream notices.

| Component | Distribution terms and scope |
| --- | --- |
| Merula source outside the separately licensed components | Apache-2.0 unless otherwise indicated. Keep the [upstream and downstream notices](NOTICE) and mark modified files. |
| LIRA, ASIO and sample rate conversion | LIRA retains Apache-2.0. Device integration and SDK headers use GPL-3.0-only. Keep the [backend terms](modules/audio-backends/LICENSING.md) and [Spatial ASIO notice](modules/audio-backends/UPSTREAM-NOTICE). |
| Media Foundation | The [decoder integration](modules/media-foundation/LICENSING.md) is GPL-3.0-or-later. For the combined build we use version 3. The E-AC-3 and TrueHD libraries retain their original Apache grants. |
| Inferno | The [AoIP crate](modules/inferno-windows/inferno_aoip/LICENSE) offers GPL-3.0-or-later or AGPL-3.0-or-later. Merula uses GPLv3 for the standard build. Nested dependencies have their own terms. |
| FreeSurround | Adapter and decoder are GPL-3.0-or-later. The build uses version 3. Preserve the [KissFFT copyright and terms](modules/freesurround/vendor/kissfft/COPYING). |
| Desktop tray | The [FSA integration](modules/fsa-integration/LICENSE) retains the Unlicense. Merula uses a stock Windows icon at runtime. No rights to the original artwork are claimed. |
| ROAR, MinHook, Rust crates and runtime libraries | Keep [third-party notices](THIRD_PARTY_NOTICES.md), [ROAR license](licenses/ROAR-LICENSE), [patent terms](licenses/ROAR-PATENTS), and the licenses of the selected builds. |

## Redistributing binaries

Provide the matching Merula corresponding-source archive next to the binary archive with equivalent access at no extra charge. The pair must be built from the same revision. Include the preferred form for modification, interface definitions, applicable dependency sources, patches and the scripts needed to build and install the covered work. Keep the license texts, applicable notices, modification dates and attribution with redistributed copies. If adding an installer or changing dependencies, check source completeness again for the actual delivered files. See GPLv3 sections 4–6 and Apache-2.0 section 4.

See [MODIFICATIONS.md](MODIFICATIONS.md) for the derivative history and the handling of formats that cannot carry comments. [Release preparation](docs/release.md) describes the build and verification steps. No endorsement or proprietary codec, patent or trademark clearance is implied by this distribution.
