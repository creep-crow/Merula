# Rust dependency notices for the Merula binaural renderer

This inventory covers the external Cargo packages reachable from
`nsp-binaural` for `x86_64-pc-windows-gnullvm`. It includes the four direct
registry dependencies, their transitive dependencies and the tools used to
build them. The local `nsp-binaural` and `nsp-profile-windows` crates are
Merula components under [Apache License 2.0](../../../LICENSE). The
[distribution terms](../../../LICENSING.md) cover the combined application.
See also [third-party notices](../../../THIRD_PARTY_NOTICES.md) for other
components. Measurement data and acoustic model coefficients have separate
provenance.

## License terms

For packages offering a choice that includes Apache-2.0, Merula uses the
Apache-2.0 option. The root [LICENSE](../../../LICENSE) supplies the text.
The legacy Cargo spelling `MIT/Apache-2.0` denotes a choice of licenses.
`unicode-ident` additionally requires Unicode-3.0. Six packages use MIT alone
and `foldhash` uses Zlib. Their notices and the Unicode terms appear below.
All upstream offers and source notices remain in effect.

The source archive preserves the registry sources under
`dependency-sources/cargo/`. The Windows archive collects available upstream
license files under `notices/cargo/`. Its `notices/cargo-dependencies.json`
lists cached packages, which can include other targets and other modules.
The tables below use the dependency graph for this renderer.

## Package inventory

The Croksor column follows `modules/croksor/Cargo.lock` with `aoip-output`.
The standalone column follows `modules/binaural-renderer/Cargo.lock`.
Each resolution contains 47 target packages and 8 packages used only during
the build. Eleven versions differ between the two lockfiles. Package names
link to the Croksor versions on crates.io. A different standalone version
has its own link. Credits follow the packages’ license files, source
headers and author metadata.

### Direct dependencies

| Package | Croksor | Standalone | Declared license | Upstream credit |
|---|---|---|---|---|
| [netcdf-reader](https://crates.io/crates/netcdf-reader/0.13.1) | `0.13.1` | `0.13.1` | `MIT OR Apache-2.0` | roteiro-gis/netcdf-rust contributors |
| [realfft](https://crates.io/crates/realfft/3.5.1) | `3.5.1` | `3.5.1` | `MIT` | Copyright (c) 2020 Henrik Enquist and RealFFT contributors |
| [rubato](https://crates.io/crates/rubato/5.1.1) | `5.1.1` | `5.1.1` | `MIT OR Apache-2.0` | Copyright (c) 2020 Henrik Enquist |
| [rustfft](https://crates.io/crates/rustfft/6.4.1) | `6.4.1` | `6.4.1` | `MIT OR Apache-2.0` | The RustFFT Developers (2015), Allen Welkie and Elliott Mahler |

[NetCDF Reader](https://github.com/roteiro-gis/netcdf-rust/tree/2ba2501be5115868cfefddb82907903104f4ba61)
uses the `netcdf4` feature with default features off. The resolved
`hdf5-reader` enables LZ4 and Rayon. DEFLATE uses the Rust backend of
`flate2`. [Rubato](https://github.com/HEnquist/rubato) enables
`fft_resampler` with default features off. It also depends on
[RealFFT](https://github.com/HEnquist/realfft), which uses
[RustFFT](https://github.com/ejmahler/RustFFT).

### File reading, storage and parallel processing

| Package | Croksor | Standalone | Declared license | Upstream credit |
|---|---|---|---|---|
| [adler2](https://crates.io/crates/adler2/2.0.1) | `2.0.1` | `2.0.1` | `0BSD OR MIT OR Apache-2.0` | Jonas Schievink |
| [cfg-if](https://crates.io/crates/cfg-if/1.0.4) | `1.0.4` | [1.0.5](https://crates.io/crates/cfg-if/1.0.5) | `MIT OR Apache-2.0` | Copyright (c) 2014 Alex Crichton |
| [crc32fast](https://crates.io/crates/crc32fast/1.5.6) | `1.5.6` | `1.5.6` | `MIT OR Apache-2.0` | Copyright (c) 2018 Sam Rijs, Alex Crichton and contributors |
| [crossbeam-deque](https://crates.io/crates/crossbeam-deque/0.8.8) | `0.8.8` | `0.8.8` | `MIT OR Apache-2.0` | Copyright (c) 2019 The Crossbeam Project Developers |
| [crossbeam-epoch](https://crates.io/crates/crossbeam-epoch/0.9.21) | `0.9.21` | `0.9.21` | `MIT OR Apache-2.0` | Copyright (c) 2019 The Crossbeam Project Developers |
| [crossbeam-utils](https://crates.io/crates/crossbeam-utils/0.8.21) | `0.8.21` | [0.8.23](https://crates.io/crates/crossbeam-utils/0.8.23) | `MIT OR Apache-2.0` | Copyright (c) 2019 The Crossbeam Project Developers |
| [either](https://crates.io/crates/either/1.15.0) | `1.15.0` | [1.19.0](https://crates.io/crates/either/1.19.0) | `MIT OR Apache-2.0` | bluss (2015) |
| [flate2](https://crates.io/crates/flate2/1.1.11) | `1.1.11` | `1.1.11` | `MIT OR Apache-2.0` | Alex Crichton and The Rust Project Developers |
| [foldhash](https://crates.io/crates/foldhash/0.2.0) | `0.2.0` | `0.2.0` | `Zlib` | Copyright (c) 2024 Orson Peters |
| [hashbrown](https://crates.io/crates/hashbrown/0.17.0) | `0.17.0` | [0.17.2](https://crates.io/crates/hashbrown/0.17.2) | `MIT OR Apache-2.0` | Copyright (c) 2016 Amanieu d'Antras |
| [hdf5-core](https://crates.io/crates/hdf5-core/0.13.1) | `0.13.1` | `0.13.1` | `MIT OR Apache-2.0` | roteiro-gis/netcdf-rust contributors |
| [hdf5-reader](https://crates.io/crates/hdf5-reader/0.13.1) | `0.13.1` | `0.13.1` | `MIT OR Apache-2.0` | roteiro-gis/netcdf-rust contributors |
| [libc](https://crates.io/crates/libc/0.2.186) | `0.2.186` | [0.2.192](https://crates.io/crates/libc/0.2.192) | `MIT OR Apache-2.0` | Copyright (c) The Rust Project Developers |
| [lock_api](https://crates.io/crates/lock_api/0.4.14) | `0.4.14` | `0.4.14` | `MIT OR Apache-2.0` | The Rust Project Developers and Amanieu d’Antras |
| [lru](https://crates.io/crates/lru/0.19.2) | `0.19.2` | `0.19.2` | `MIT` | Copyright (c) 2016 Jerome Froelich |
| [lz4_flex](https://crates.io/crates/lz4_flex/0.14.2) | `0.14.2` | `0.14.2` | `MIT` | Copyright (c) 2020 Pascal Seitz |
| [matrixmultiply](https://crates.io/crates/matrixmultiply/0.3.11) | `0.3.11` | `0.3.11` | `MIT/Apache-2.0` | Ulrik Sverdrup “bluss”, R. Janis Goldschmidt, DutchGhost and matrixmultiply authors |
| [memmap2](https://crates.io/crates/memmap2/0.9.12) | `0.9.12` | `0.9.12` | `MIT OR Apache-2.0` | Yevhenii Reizner (2020), Dan Burkert (2015) |
| [miniz_oxide](https://crates.io/crates/miniz_oxide/0.9.1) | `0.9.1` | `0.9.1` | `MIT OR Zlib OR Apache-2.0` | RAD Game Tools and Valve Software (2013–2014), Rich Geldreich and Tenacious Software LLC (2010–2014), Frommi (2017), oyvindln (2017–2024) |
| [ndarray](https://crates.io/crates/ndarray/0.17.2) | `0.17.2` | `0.17.2` | `MIT OR Apache-2.0` | Ulrik Sverdrup “bluss”, Jim Turner and ndarray developers |
| [netcdf-core](https://crates.io/crates/netcdf-core/0.13.1) | `0.13.1` | `0.13.1` | `MIT OR Apache-2.0` | roteiro-gis/netcdf-rust contributors |
| [parking_lot](https://crates.io/crates/parking_lot/0.12.5) | `0.12.5` | `0.12.5` | `MIT OR Apache-2.0` | The Rust Project Developers and Amanieu d’Antras |
| [parking_lot_core](https://crates.io/crates/parking_lot_core/0.9.12) | `0.9.12` | `0.9.12` | `MIT OR Apache-2.0` | The Rust Project Developers and Amanieu d’Antras |
| [rawpointer](https://crates.io/crates/rawpointer/0.2.1) | `0.2.1` | `0.2.1` | `MIT/Apache-2.0` | bluss and rawpointer developers |
| [rayon](https://crates.io/crates/rayon/1.12.0) | `1.12.0` | `1.12.0` | `MIT OR Apache-2.0` | The Rust Project Developers and Rayon contributors |
| [rayon-core](https://crates.io/crates/rayon-core/1.13.0) | `1.13.0` | `1.13.0` | `MIT OR Apache-2.0` | The Rust Project Developers and Rayon contributors |
| [scopeguard](https://crates.io/crates/scopeguard/1.2.0) | `1.2.0` | `1.2.0` | `MIT OR Apache-2.0` | Copyright (c) 2016-2019 Ulrik Sverdrup "bluss" and scopeguard developers |
| [simd-adler32](https://crates.io/crates/simd-adler32/0.3.10) | `0.3.10` | `0.3.10` | `MIT` | Copyright (c) [2021] [Marvin Countryman] |
| [smallvec](https://crates.io/crates/smallvec/1.15.1) | `1.15.1` | [1.16.7](https://crates.io/crates/smallvec/1.16.7) | `MIT OR Apache-2.0` | Copyright (c) 2018 The Servo Project Developers |
| [thiserror](https://crates.io/crates/thiserror/2.0.24) | `2.0.24` | `2.0.24` | `MIT OR Apache-2.0` | David Tolnay |
| [twox-hash](https://crates.io/crates/twox-hash/2.1.5) | `2.1.5` | `2.1.5` | `MIT` | Copyright (c) 2015 Jake Goulding |
| [windows-link](https://crates.io/crates/windows-link/0.2.1) | `0.2.1` | `0.2.1` | `MIT OR Apache-2.0` | Copyright (c) Microsoft Corporation. |

### Audio buffers, resampling and numerical routines

| Package | Croksor | Standalone | Declared license | Upstream credit |
|---|---|---|---|---|
| [audio-codec-algorithms](https://crates.io/crates/audio-codec-algorithms/0.8.1) | `0.8.1` | `0.8.1` | `0BSD OR Apache-2.0` | Copyright (c) 2024-2025 The Contributors of Audio Codec Algorithms |
| [audioadapter](https://crates.io/crates/audioadapter/5.0.0) | `5.0.0` | `5.0.0` | `MIT OR Apache-2.0` | Copyright (c) 2026 Henrik Enquist |
| [audioadapter-buffers](https://crates.io/crates/audioadapter-buffers/5.2.0) | `5.2.0` | `5.2.0` | `MIT OR Apache-2.0` | Copyright (c) 2026 Henrik Enquist |
| [audioadapter-sample](https://crates.io/crates/audioadapter-sample/5.2.0) | `5.2.0` | `5.2.0` | `MIT OR Apache-2.0` | Copyright (c) 2026 Henrik Enquist |
| [num-complex](https://crates.io/crates/num-complex/0.4.6) | `0.4.6` | `0.4.6` | `MIT OR Apache-2.0` | Copyright (c) 2014 The Rust Project Developers |
| [num-integer](https://crates.io/crates/num-integer/0.1.47) | `0.1.47` | `0.1.47` | `MIT OR Apache-2.0` | Copyright (c) 2014 The Rust Project Developers |
| [num-traits](https://crates.io/crates/num-traits/0.2.19) | `0.2.19` | `0.2.19` | `MIT OR Apache-2.0` | Copyright (c) 2014 The Rust Project Developers |
| [primal-check](https://crates.io/crates/primal-check/0.3.4) | `0.3.4` | `0.3.4` | `MIT OR Apache-2.0` | Copyright (c) 2014 Huon Wilson |
| [strength_reduce](https://crates.io/crates/strength_reduce/0.2.4) | `0.2.4` | `0.2.4` | `MIT OR Apache-2.0` | Copyright (c) 2015 The RustFFT Developers |
| [transpose](https://crates.io/crates/transpose/0.2.3) | `0.2.3` | `0.2.3` | `MIT OR Apache-2.0` | Copyright (c) 2022 The transpose Developers |
| [windowfunctions](https://crates.io/crates/windowfunctions/0.1.1) | `0.1.1` | `0.1.1` | `MIT` | Copyright (c) 2025 Henrik Enquist |

### Build dependencies and procedural macros

| Package | Croksor | Standalone | Declared license | Upstream credit |
|---|---|---|---|---|
| [autocfg](https://crates.io/crates/autocfg/1.5.1) | `1.5.1` | [1.5.2](https://crates.io/crates/autocfg/1.5.2) | `Apache-2.0 OR MIT` | Copyright (c) 2018 Josh Stone |
| [proc-macro2](https://crates.io/crates/proc-macro2/1.0.106) | `1.0.106` | [1.0.112](https://crates.io/crates/proc-macro2/1.0.112) | `MIT OR Apache-2.0` | David Tolnay, Alex Crichton |
| [quote](https://crates.io/crates/quote/1.0.45) | `1.0.45` | [1.0.47](https://crates.io/crates/quote/1.0.47) | `MIT OR Apache-2.0` | David Tolnay |
| [syn](https://crates.io/crates/syn/2.0.117) | `2.0.117` | [2.0.119](https://crates.io/crates/syn/2.0.119) | `MIT OR Apache-2.0` | David Tolnay |
| [syn](https://crates.io/crates/syn/3.0.10) | `3.0.10` | `3.0.10` | `MIT OR Apache-2.0` | David Tolnay |
| [thiserror-impl](https://crates.io/crates/thiserror-impl/2.0.24) | `2.0.24` | `2.0.24` | `MIT OR Apache-2.0` | David Tolnay |
| [unicode-ident](https://crates.io/crates/unicode-ident/1.0.24) | `1.0.24` | [1.0.27](https://crates.io/crates/unicode-ident/1.0.27) | `(MIT OR Apache-2.0) AND Unicode-3.0` | David Tolnay and Unicode, Inc. |
| [visibility](https://crates.io/crates/visibility/0.1.1) | `0.1.1` | `0.1.1` | `Zlib OR MIT OR Apache-2.0` | Copyright (c) 2024 Daniel Henry-Mantilla |

### NetCDF and HDF5 source provenance

`netcdf-reader`, `netcdf-core`, `hdf5-reader` and `hdf5-core` version
0.13.1 identify the same [upstream revision](https://github.com/roteiro-gis/netcdf-rust/commit/2ba2501be5115868cfefddb82907903104f4ba61)
in their `.cargo_vcs_info.json` files. All four published archives declare
`MIT OR Apache-2.0` in `Cargo.toml` and the README. They contain no standalone
license or NOTICE file. Retain this attribution and the root Apache-2.0
license with these packages. The digests below identify the original
crates.io archives.

| Archive | SHA-256 |
|---|---|
| [hdf5-core-0.13.1](https://crates.io/crates/hdf5-core/0.13.1) | `3c3084a94cf1be26110bc0355755ea0299db915cc230743c28ebe77c684d3fec` |
| [hdf5-reader-0.13.1](https://crates.io/crates/hdf5-reader/0.13.1) | `f147d89399f49b290927d496a53a256abf472f31b4b8415cec8268aa6f23f0bd` |
| [netcdf-core-0.13.1](https://crates.io/crates/netcdf-core/0.13.1) | `35a605aec3e95a4dc8c9de3c9734a07d8176fcd1cb73c03a829de8584e187570` |
| [netcdf-reader-0.13.1](https://crates.io/crates/netcdf-reader/0.13.1) | `d22ac7e58650cb7c6e9e499728b5d63b6e384d0173464e5e6ada58561907267a` |

### Comparison with Merula `794062f`

- The renderer adds `netcdf-reader`, `rubato` and `realfft` as direct
  dependencies, retains `rustfft` and removes `sofar`. Croksor already
  resolved `realfft` 3.5.1 through `aom-roar`.
- The renderer’s Windows graph grows from 22 to 55 registry package
  versions, with 39 additions and 6 removals. Across Croksor, 28 versions
  enter the Windows graph, including the build-only `visibility` macro.
  Three leave it, namely `sofar` 0.4.2, `winnow` 1.0.5 and `bitflags` 2.13.2.
  Other uses of `bitflags` and `winnow` retain their own versions.
- The full Croksor lockfile adds 29 registry package versions and removes
  two. Its additional `redox_syscall` 0.5.18 entry retains `bitflags` 2.13.2
  for Redox. The Windows inventory excludes platform-specific branches
  for other targets.

Counts use Cargo 1.97.1 with locked offline metadata (format 1) for
`x86_64-pc-windows-gnullvm`. They include normal and
build edges from the named package and exclude development dependencies.
Build-only rows cover build scripts’ dependencies, procedural macros and
their private dependencies. The inventory describes resolved inputs.
Link-time optimization can remove unused code.

## MIT license

The following six packages have identical permission and warranty clauses
apart from line wrapping. The clauses apply individually to each package
and its copyright notice.

```text
MIT License

lru 0.19.2
Copyright (c) 2016 Jerome Froelich

lz4_flex 0.14.2
Copyright (c) 2020 Pascal Seitz

realfft 3.5.1
Copyright (c) 2020 Henrik Enquist and RealFFT contributors

simd-adler32 0.3.10
Copyright (c) [2021] [Marvin Countryman]

twox-hash 2.1.5
Copyright (c) 2015 Jake Goulding

windowfunctions 0.1.1
Copyright (c) 2025 Henrik Enquist

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Zlib license for foldhash 0.2.0

```text
Copyright (c) 2024 Orson Peters

This software is provided 'as-is', without any express or implied warranty. In
no event will the authors be held liable for any damages arising from the use of
this software.

Permission is granted to anyone to use this software for any purpose, including
commercial applications, and to alter it and redistribute it freely, subject to
the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim
    that you wrote the original software. If you use this software in a product,
    an acknowledgment in the product documentation would be appreciated but is
    not required.

2. Altered source versions must be plainly marked as such, and must not be
    misrepresented as being the original software.

3. This notice may not be removed or altered from any source distribution.
```

## Unicode license for unicode-ident 1.0.24 and 1.0.27

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2023 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

## SciPy attribution in the ndarray documentation

The source archive includes the example in
`ndarray-0.17.2/src/doc/ndarray_for_numpy_users/rk_step.rs`.
That example carries the following terms.

```text
Copyright (c) 2001, 2002 Enthought, Inc.
All rights reserved.

Copyright (c) 2003-2017 SciPy Developers.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

  a. Redistributions of source code must retain the above copyright notice,
     this list of conditions and the following disclaimer.
  b. Redistributions in binary form must reproduce the above copyright
     notice, this list of conditions and the following disclaimer in the
     documentation and/or other materials provided with the distribution.
  c. Neither the name of Enthought nor the names of the SciPy Developers
     may be used to endorse or promote products derived from this software
     without specific prior written permission.


THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDERS OR CONTRIBUTORS
BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY,
OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF
THE POSSIBILITY OF SUCH DAMAGE.
```
