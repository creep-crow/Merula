# Licensing
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

This integration is distributed as GPL-3.0-or-later because its decoder links the GPL bridge API and adapter crates. It is not covered by the root Apache license as a whole.

The E-AC-3 library, TrueHD library and original Harletty adapter sources retain their upstream Apache-2.0 notices; bridge_api retains GPL-3.0-or-later. The adapter crate manifests describe the resulting linked artifacts as GPL-3.0-or-later. See each vendored LICENSE, Cargo.toml and vendor/ORIGINS.json. MinHook is built from the repository's pinned work/minhook and retains its BSD license.

Merula modifications through 2026-12-27 include changes to the vendored E-AC-3 decoder, bridge API and Dolby family adapter. They affect coupling, dithering, spectral extension, channel mapping, dynamic range and object metadata timing. The TrueHD library retains its upstream code. Its integration and metadata translation changed in the adapter. See [source origins](decoder/vendor/ORIGINS.json). The runtime uses the bundled integration for decoding. Codec names describe compatibility and do not imply endorsement or a separate commercial license.
