# Build the Windows product
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

Run the [product build command](../README.md) from the repository root on Windows x64. Supply an explicit Python executable.

| Dependency | Expected location |
| --- | --- |
| MinHook at `c3fcafdc10146beb5919319d0683e44e3c30d537` | `work/minhook` |
| [ROAR 1.2.1](https://github.com/AOMediaCodec/roar/tree/9db9db327af0e578e0098fa4176cdb98f34b90bb) at `9db9db327af0e578e0098fa4176cdb98f34b90bb` | Original checkout in `work/roar-1.2.1`, patched Cargo dependency in `work/roar-product-1.2.1` |
| LLVM-MinGW 20261006 UCRT x86-64 | `work/rust-bootstrap/llvm-fast/llvm-mingw-20261006-ucrt-x86_64` |
| Zig 0.13.0 x86-64 | `work/zig-bootstrap/zig-windows-x86_64-0.13.0` |
| Rust 1.97.1 x86_64-pc-windows-gnullvm and Cargo registry cache | `work/rust/rustup` and `work/rust/cargo` |
| OpenVINO CPU development and runtime files for `-WasapiUpmix` | `work/joint-cpu-deps/openvino` |

In a clean checkout, run `./tools/ci/Prepare-Windows.ps1 -Stage All` to prepare
the toolchains and fetch locked dependencies. Use `-Stage Sources` when the
toolchains are already prepared. Both commands refresh managed source caches
under `work/`. Keep any local dependency edits outside those directories.

The bootstrap creates a separate ROAR checkout, verifies the [seven OLR
patches](../modules/croksor/patches/README.md) in both directions and swaps in
the validated product tree before Cargo fetches dependencies. The standalone
[Croksor build](../modules/croksor/Build.ps1) can create a missing product
checkout from the local pin. It rejects partial patch stacks and unexpected
files, including ignored files. Put build outputs outside the checkout.
See [CI scope](ci.md) for the offline checks.

The build stages Merula.exe in `build/fsa-integration/bin` and the scheduler, receiver, Croksor and web assets in `build/nsp-product`. Browser identity requires Node.js at runtime when enabled. See the [README](../README.md) for capture compatibility and Node.js configuration.

The product entry point is `tools/Build-Product.ps1`. The retired `tools/Build-Alpha.ps1` is not a current product entry point. The build output still depends on the source
checkout and prepared dependency directories; it is not a standalone
installation package.


| Switch | Additional build inputs |
| --- | --- |
| `-MediaFoundation` | Source decoder and Windows MFT/router components |
| `-PcmCapture` | PCM capture and ingress, with profile generation and native checks |
| `-BrowserIdentity` | Implies PCM; browser backend and separately configured Node agent |
| `-Wasapi` | Stereo WASAPI output; does not itself imply PCM capture |
| `-WasapiUpmix` | Implies PCM/WASAPI; FreeSurround 480/240 and OpenVINO CPU Joint |

The CPU upmix SDK is separate from the base toolchain. Inference models and
LSAC measurement filters are not generated or bundled by the product build.
The public product omits extra AudioSrv enumeration and uses native Windows
format support. See [development](development.md) for ownership and tests,
and [release preparation](release.md) for independently deployable packages.
