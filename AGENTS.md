# AGENTS.md

This file documents the local lint, format, build, test, and source-manifest
commands required by CI for contributors and coding agents working in
`Merula`.

## Repository Scope and Vendored Exclusions

Production modules live under `modules/`, and supporting scripts live under
`tools/`. Root linters and formatters exclude vendored third-party trees to
avoid upstream merge conflicts and unnecessary manifest churn:

- `modules/inferno-windows/`
- `modules/media-foundation/decoder/vendor/`
- `modules/audio-backends/third_party/`
- `modules/freesurround/vendor/`

Do not strip trailing whitespace or rewrite line endings in `.patch` files.

## Pre-commit Setup

Install the hash-verified CI Python toolsets once per clone (Python 3.12):

```bash
python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-lint.txt
python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-windows-schema.txt
pre-commit install
```

(`pre-commit` automatically runs pinned `ruff` 0.17.6 via `.pre-commit-config.yaml`.)

Run all default hooks (hygiene, Ruff lint/format, Biome semantic JavaScript
linting via `biome-lint`, Markdown encoding, JavaScript syntax via
`js-syntax-check`, and source manifest verification):

```bash
pre-commit run --all-files
```

To run only the pinned Biome semantic JavaScript linter across all tracked
first-party `.js` and `.mjs` files (configured by root `biome.json` without
npm dependencies):

```bash
pre-commit run biome-lint --all-files
```

When Rust and Zig 0.13.0 are on `PATH`, you can also run the manual native
format hooks:

```bash
pre-commit run --hook-stage manual --all-files
```

## Fast Static Checks (Linux CI: `.github/workflows/lint.yml`)

Every push and pull request to `main` or `alphadev`—as well as every `v*` tag
push and manual dispatch of `.github/workflows/windows-release.yml` via
`workflow_call`—runs these strict check-only commands on `ubuntu-latest`
(`pre-commit run --all-files` executes Ruff lint/format, `biome-lint` for
semantic JavaScript checks configured by `biome.json`, Markdown encoding,
`js-syntax-check` via `node --check`, and `Verify-Candidate.py` last):

```bash
python -m unittest discover -s tools/ci -p 'test_*.py' -v
python -m unittest discover -s modules/croksor -p 'test_abi_exports.py' -v
actionlint .github/workflows/*.yml
pre-commit run --all-files
```

To auto-format first-party Python files locally before committing:

```bash
ruff format tools modules
```

## Cross-Platform Unit Tests (Linux CI: `.github/workflows/lint.yml`)

In parallel with the `lint` job, the `cross-platform-tests` job on
`ubuntu-latest` runs all cross-platform Python and Node suites (including
`test-spatial-pattern.js` via `npm run test:offline`, with its optional replay
fixture skipped when absent, plus the 25 Python test modules in
`modules/lsac-capture/tests/` with pinned `numpy==2.5.4`, skipping only the
Windows `WinDLL` mutex ownership test on non-Windows):

```bash
python -m unittest discover -s modules/croksor -p 'test_*.py' -v
python -m unittest discover -s tools/edid-probe -p 'test_*.py' -v
python -m unittest discover -s modules/visualization-contract -p 'test_*.py' -v
python -m unittest discover -s tools/capture-profile -p 'test_pe_helpers.py' -v
(cd modules/visualization-frontend && NPM_CONFIG_UPDATE_NOTIFIER=false npm run test:offline)
node --test modules/browser-identity/atomic-file.test.mjs modules/browser-identity/media-internals-cache.test.mjs modules/browser-identity/worker-agent.test.mjs
python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-lsac-tests.txt
PYTHONPATH=modules/lsac-capture python -m unittest discover -s modules/lsac-capture/tests -p 'test_*.py' -v
```

### Refreshing Hash-Locked CI Requirements

All CI `pip install` steps install wheels from committed hash-locked files under
`tools/ci/` (`requirements-lint.txt`, `requirements-lsac-tests.txt`, and
`requirements-windows-schema.txt`), enforced by
`tools/ci/test_workflow_pip_hashes.py`. When upgrading a pinned Python tool
version (keep `requirements-lsac-tests.txt` aligned with
`modules/lsac-capture/upstreams.lock.json`):

```bash
printf 'pre-commit==4.7.0\n' | uv pip compile --universal --python-version 3.12 --generate-hashes --no-header --no-annotate - -o tools/ci/requirements-lint.txt
printf 'numpy==2.5.4\n' | uv pip compile --universal --python-version 3.12 --generate-hashes --no-header --no-annotate - -o tools/ci/requirements-lsac-tests.txt
printf 'jsonschema==4.26.0\n' | uv pip compile --universal --python-version 3.12 --generate-hashes --no-header --no-annotate - -o tools/ci/requirements-windows-schema.txt
```

Restore the file header comment, update `docs/core-source-manifest.json`, and
verify with `python -m unittest discover -s tools/ci -p 'test_*.py' -v` and
`python tools/ci/Verify-Candidate.py`.

### Refreshing Pinned GitHub Actions SHAs

Every non-local `uses:` entry across `.github/workflows/*.yml` must pin a full
40-character lowercase hexadecimal commit SHA with a trailing `# vX.Y.Z`
version comment (local `./` reusable workflow calls such as
`./.github/workflows/lint.yml` remain allowed), enforced by
`tools/ci/test_workflow_action_pins.py`.

When upgrading a pinned GitHub Action locally:

1. Resolve the target release tag to its underlying commit SHA (preferring the
   dereferenced `^{}` commit SHA when the tag is annotated):

   ```bash
   git ls-remote --tags https://github.com/actions/checkout.git refs/tags/v7.0.1^{} refs/tags/v7.0.1
   ```

2. Update the `<owner>/<repo>@<40-char-sha> # vX.Y.Z` reference in every
   affected workflow under `.github/workflows/*.yml`.
3. Refresh the LF-normalized SHA-256 entries in `docs/core-source-manifest.json`.
4. Verify locally:

   ```bash
   python -m unittest discover -s tools/ci -p 'test_*.py' -v
   actionlint .github/workflows/*.yml
   python tools/ci/Verify-Candidate.py
   ```

## Native Windows Lint Checks (Windows CI: `.github/workflows/windows-build.yml`, `.github/workflows/windows-release.yml`)

After bootstrapping pinned toolchains with `./tools/ci/Prepare-Windows.ps1 -Stage All`,
Windows CI runs strict check-only native linting via `./tools/ci/Lint-Windows.ps1`:

```powershell
./tools/ci/Lint-Windows.ps1
```

This script executes:

1. **Rust formatting** (`rustfmt` on pinned Rust `1.97.1-x86_64-pc-windows-gnullvm`):
   ```powershell
   cargo +1.97.1-x86_64-pc-windows-gnullvm fmt --manifest-path modules/native-receiver/Cargo.toml '--' --check
   cargo +1.97.1-x86_64-pc-windows-gnullvm fmt --manifest-path modules/croksor/Cargo.toml '--' --check
   cargo +1.97.1-x86_64-pc-windows-gnullvm fmt --manifest-path modules/lsac-adapter/Cargo.toml '--' --check
   cargo +1.97.1-x86_64-pc-windows-gnullvm fmt --manifest-path modules/binaural-renderer/Cargo.toml '--' --check
   cargo +1.97.1-x86_64-pc-windows-gnullvm fmt --manifest-path modules/binaural-renderer/profile-windows/Cargo.toml '--' --check
   cargo +1.97.1-x86_64-pc-windows-gnullvm fmt --manifest-path modules/binaural-renderer/vector/Cargo.toml '--' --check
   cargo +1.97.1-x86_64-pc-windows-gnullvm fmt --manifest-path modules/media-foundation/decoder/Cargo.toml '--' --check
   ```
2. **Rust linting** (`clippy` offline with lockfiles, all targets, default and shipped AoIP features for `croksor`, warnings denied):
   ```powershell
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --all-targets --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/native-receiver/Cargo.toml '--' -D warnings
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --config tools/aoip/cargo-official-index.toml --all-targets --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/croksor/Cargo.toml '--' -D warnings
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --config tools/aoip/cargo-official-index.toml --all-targets --features aoip-output --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/croksor/Cargo.toml '--' -D warnings
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --all-targets --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/lsac-adapter/Cargo.toml '--' -D warnings
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --all-targets --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/Cargo.toml '--' -D warnings
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --all-targets --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/profile-windows/Cargo.toml '--' -D warnings
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --all-targets --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/vector/Cargo.toml '--' -D warnings
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --all-targets --features force-portable --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/vector/Cargo.toml '--' -D warnings
   $env:HARLETTY_BUILD_OMNIPHONY_COMMIT = 'nsp-vendored-bridge-api-0.6.0'
   cargo +1.97.1-x86_64-pc-windows-gnullvm clippy --all-targets --no-deps --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/media-foundation/decoder/Cargo.toml '--' -D warnings
   ```
3. **Zig formatting** (pinned Zig `0.13.0`):
   ```powershell
   & $env:NSP_ZIG fmt --check modules/zig-scheduler tools/asio-output/Test-HostAbi.zig
   ```
4. **PowerShell syntax check**:
   Parses every first-party tracked `.ps1` file with
   `[System.Management.Automation.Language.Parser]::ParseFile` and fails on any
   syntax error.

## Build and Isolated Contract Tests

Windows CI (`.github/workflows/windows-build.yml`) splits validation into six
standalone jobs while keeping a single `source-and-contracts` status check for
branch protection (`push` and `pull_request` run all shards and reject skipped
shards, while `workflow_dispatch` selects affected shards incrementally):

1. **`changes` (`ubuntu-latest`)**: detects affected validation shards and
   outputs `run_build`, `run_core`, `run_rust_offline`, and `run_native_cpp`.
   On `push` and `pull_request`, all four flags are `true`; on
   `workflow_dispatch`, it selects affected shards incrementally and runs
   `tools/ci/Verify-Candidate.py` and `tools/Check-MarkdownEncoding.py .`
   directly when `run_build` is `false`.
2. **`build-and-lint` (`windows-2022`, `needs: changes`)**: verifies the source
   manifest and Markdown encoding, prepares pinned toolchains and offline
   dependencies, runs `./tools/ci/Lint-Windows.ps1`, builds the product and
   FreeSurround 480/240, re-verifies the source manifest, and uploads built
   runtime outputs (`build/nsp-product/` and companion test binaries,
   `retention-days: 1`) for `test-core`.
3. **`test-core` (`windows-2022`, `needs: [changes, build-and-lint]`)**:
   downloads built runtime outputs, installs cached, hash-locked
   `jsonschema==4.26.0` via `tools/ci/requirements-windows-schema.txt`, and
   runs `./tools/ci/Test-Candidate.ps1 -Python $env:MERULA_CI_PYTHON -Suite Core -ReuseBuiltScheduler -SkipCrossPlatform`
   with shard-scoped incremental caches and run/attempt-scoped logs
   (`public-windows-logs-core-<run_id>-<run_attempt>`).
4. **`test-rust-offline` (`windows-2022`, `needs: changes`)**: runs in parallel
   with `build-and-lint` using
   `./tools/ci/Test-Candidate.ps1 -Suite LsacAdapter,Binaural,MediaFoundationDecoder -SkipCrossPlatform`
   (`public-windows-logs-rust-offline-<run_id>-<run_attempt>`).
5. **`test-native-cpp` (`windows-2022`, `needs: changes`)**: runs in parallel
   with `build-and-lint`, prepares only pinned LLVM and Zig toolchains, and
   runs `./tools/ci/Test-Candidate.ps1 -Suite Wasapi,SincResampler,NativeCapture,Asio,SpatialRenderer,FreeSurround,PackageRelease -SkipCrossPlatform`
   (`public-windows-logs-native-cpp-<run_id>-<run_attempt>`).
6. **`source-and-contracts` (`ubuntu-latest`, `needs: [changes, build-and-lint, test-core, test-rust-offline, test-native-cpp]`, `if: always()`)**:
   aggregates all five upstream jobs so branch protection rules continue to
   target a single required check, and fails if any shard is skipped on `push`
   or `pull_request`.

Local full build and isolated contract commands:

```powershell
./tools/Build-Product.ps1 -Python (python -c "import sys; print(sys.executable)") -MediaFoundation -PcmCapture -BrowserIdentity -Wasapi -SkipCroksorTests
./modules/freesurround/Build.ps1 -TargetDirectory build/freesurround-mature480 -Window 480 -HalfHop
./tools/ci/Test-Candidate.ps1 -Python (python -c "import sys; print(sys.executable)") -ReuseBuiltScheduler
```

Standalone invocations of `./tools/Build-Product.ps1` (without `-SkipCroksorTests`)
still run Croksor release-profile tests (`cargo test --release --features aoip-output`)
during the build, and standalone `./tools/ci/Test-Candidate.ps1` (without
`-ReuseBuiltScheduler` or `-SkipCrossPlatform`) builds `merula-scheduler.exe`
fresh and executes every suite—including the six cross-platform suites
(`modules/croksor`, `tools/edid-probe`, `modules/visualization-contract`,
`tools/capture-profile/test_pe_helpers.py`, `modules/visualization-frontend`,
and `modules/browser-identity` via `atomic-file.test.mjs`,
`media-internals-cache.test.mjs`, and `worker-agent.test.mjs`)—so local runs
and `.github/workflows/windows-release.yml` retain full default coverage.
Passing `-SkipCrossPlatform` skips the six Linux-gated suites while keeping
`modules/pipeline-init`, `modules/telemetry`,
`tools/endpoint-probe/Test-NativeSend.py`,
`tools/endpoint-probe/Test-NativeReceiver.py`,
`tools/endpoint-probe/Test-Telemetry.py`,
`modules/croksor/Test-RecordingIsolation.py`,
`tools/spatial-renderer/Test-Load.py`,
`tools/capture-profile/test_extract.py`,
`tools/capture-profile/test_resolve.py`, and `PackageRelease` (`tools/ci`)
active on Windows. Core also requires the product DLLs and runs the
Windows-specific Croksor headphone, PCM ingress and LIRA tests that
cannot run on Linux.
To build `Merula.exe` and run all FSA native C tests locally (including
`nsp-control-test.exe` and `audio-layout-test.exe` with no arguments), use
`./modules/fsa-integration/Build-Integration.ps1` (pass `-FsaOnly` to skip
rebuilding Zig scheduler, telemetry, and managed hook dependencies).

Croksor feature and profile coverage split:

- **Retained PR CI (`windows-build.yml`)**: `Build-Product.ps1 -SkipCroksorTests`
  compiles the release `nsp_croksor.dll` (`--release --features aoip-output`),
  and `Test-Candidate.ps1` runs the full Croksor unit + integration suite with
  `--features aoip-output` under `[profile.test]` (`opt-level = 3`,
  `debug-assertions = true`, `overflow-checks = true`), plus a focused
  default-feature library test-target build check (`cargo test --lib --no-run`)
  in an isolated `build/ci-test/croksor-default` target directory so it does not
  invalidate `build/ci-test/croksor`. The offline differential DSP probe lives
  at `modules/croksor/examples/dsp_fixture.rs` (`cargo run --example dsp_fixture`)
  so `cargo test` runs each unique Croksor test once.
- **Default-feature coverage**: Checked on every PR by `tools/ci/Test-Candidate.ps1`
  (`cargo test --lib --no-run --target-dir build/ci-test/croksor-default` with
  default features); run `cargo test --lib` locally to execute default-feature
  unit tests.
- **Release-profile coverage (`--release --features aoip-output`)**: PR CI
  validates the compiled release `nsp_croksor.dll` via ABI export checks
  (`Check-AbiExports.py`), x64 render-stack checks (`Check-BinauralStack.py`),
  and runtime scheduler/web-host contracts (`Test-Scheduler.py`,
  `Test-WebHostUser.ps1`). Full release-profile Croksor unit and integration
  tests (`cargo test --release --features aoip-output`) continue to run in
  `.github/workflows/windows-release.yml` and standalone local
  `tools/Build-Product.ps1` (or `modules/croksor/Build.ps1 -Features aoip-output -Test`)
  runs.

`tools/ci/Test-Candidate.ps1` runs all suites by default (`-Suite All`) and keeps
all compiled test artifacts under `build/ci-test/`. To run one or more suites
locally, pass `-Suite` with any combination of `Core`, `Wasapi`, `SincResampler`,
`NativeCapture`, `Asio`, `SpatialRenderer`, `FreeSurround`, `LsacAdapter`, `Binaural`,
`MediaFoundationDecoder`, or `PackageRelease`:

```powershell
./tools/ci/Test-Candidate.ps1 -Python (python -c "import sys; print(sys.executable)") -Suite Wasapi
./tools/ci/Test-Candidate.ps1 -Python (python -c "import sys; print(sys.executable)") -Suite Asio,SpatialRenderer
```

Individual offline suites (exact CI commands; all first-party C/C++20 builds and
test suites enforce `-Wall -Wextra -Werror` via `tools/Get-NativeWarningFlags.ps1`
and `NATIVE_WARNING_FLAGS` in `tools/asio-output/_asio_harness.py`, while compiling
vendored objects separately without `-Werror` and passing third-party include
directories via `-isystem`):

```powershell
$llvm = ./tools/Resolve-LlvmBin.ps1 -Tool 'clang.exe','clang++.exe','libunwind.dll'
$warningFlags = ./tools/Get-NativeWarningFlags.ps1
$env:PATH = "$llvm;$env:PATH"

# 1. Mock-WASAPI and spatial-endpoint C++20 suite
New-Item -ItemType Directory -Force build/ci-test/wasapi | Out-Null
& "$llvm/clang++.exe" -std=c++20 -O2 @warningFlags -DNSP_WASAPI_MOCK_TEST -DNOMINMAX -Imodules/audio-backends/src -Imodules/audio-backends/tests modules/audio-backends/tests/wasapi_pool_tests.cpp modules/audio-backends/src/wasapi_pool.cpp modules/audio-backends/src/sinc_resampler.cpp -o build/ci-test/wasapi/wasapi_pool_tests.exe
./build/ci-test/wasapi/wasapi_pool_tests.exe
& "$llvm/clang++.exe" -std=c++20 -O2 @warningFlags -DNOMINMAX -Imodules/audio-backends/src modules/audio-backends/tests/spatial_endpoint_guard_tests.cpp modules/audio-backends/src/spatial_endpoint_guard.cpp -o build/ci-test/wasapi/spatial_endpoint_guard_tests.exe
./build/ci-test/wasapi/spatial_endpoint_guard_tests.exe
& "$llvm/clang++.exe" -std=c++20 -O2 @warningFlags -DUNICODE -D_UNICODE -DNOMINMAX -DNSP_SPATIAL_ENDPOINT_TEST -Imodules/audio-backends/src modules/audio-backends/tests/spatial_endpoint_windows_tests.cpp modules/audio-backends/src/spatial_endpoint_windows.cpp modules/audio-backends/src/spatial_endpoint_guard.cpp -lole32 -luuid -lruntimeobject -o build/ci-test/wasapi/spatial_endpoint_windows_tests.exe
./build/ci-test/wasapi/spatial_endpoint_windows_tests.exe

# 2. Sinc resampler C++20 deterministic suite
New-Item -ItemType Directory -Force build/ci-test/sinc-resampler | Out-Null
& "$llvm/clang++.exe" -std=c++20 -O2 @warningFlags -DNOMINMAX -Imodules/audio-backends/src modules/audio-backends/tests/sinc_resampler_tests.cpp modules/audio-backends/src/sinc_resampler.cpp -o build/ci-test/sinc-resampler/sinc_resampler_tests.exe
./build/ci-test/sinc-resampler/sinc_resampler_tests.exe --deterministic

# 3. Native-capture synthetic 48 kHz recovery suite
New-Item -ItemType Directory -Force build/ci-test/native-capture | Out-Null
& "$llvm/clang.exe" -O2 -fms-extensions @warningFlags -Imodules/native-capture modules/native-capture/test_capture_recovery.c -o build/ci-test/native-capture/test_capture_recovery.exe
./build/ci-test/native-capture/test_capture_recovery.exe

# 4. ASIO fake-driver & Zig host-ABI / control-worker suites + spatial-renderer gain-ramp & planar-SoA suites
python tools/asio-output/Test-DeviceModule.py --compiler "$llvm/clang++.exe" --output build/ci-test/asio --host-abi
python tools/asio-output/Test-ControlWorker.py
New-Item -ItemType Directory -Force build/ci-test/spatial-renderer | Out-Null
& "$llvm/clang++.exe" -std=c++20 -O2 @warningFlags -DUNICODE -D_UNICODE -DNOMINMAX -Imodules/audio-backends/src modules/audio-backends/tests/native_scene_gain_ramp_tests.cpp modules/audio-backends/src/native_scene.cpp modules/audio-backends/src/metadata_renderer.cpp modules/audio-backends/src/point_geometry.cpp modules/audio-backends/src/speaker_identity.cpp -o build/ci-test/spatial-renderer/native_scene_gain_ramp_tests.exe
./build/ci-test/spatial-renderer/native_scene_gain_ramp_tests.exe
& "$llvm/clang++.exe" -std=c++20 -O2 @warningFlags -DUNICODE -D_UNICODE -DNOMINMAX -DNSP_SPATIAL_BUILD -Imodules/audio-backends/src modules/audio-backends/tests/spatial_renderer_planar_soa_tests.cpp modules/audio-backends/src/spatial_renderer_c.cpp modules/audio-backends/src/native_scene.cpp modules/audio-backends/src/metadata_renderer.cpp modules/audio-backends/src/point_geometry.cpp modules/audio-backends/src/speaker_identity.cpp -o build/ci-test/spatial-renderer/spatial_renderer_planar_soa_tests.exe
./build/ci-test/spatial-renderer/spatial_renderer_planar_soa_tests.exe

# 5. FreeSurround 480-sample half-hop fidelity suite
New-Item -ItemType Directory -Force build/ci-test/freesurround | Out-Null
& "$llvm/clang.exe" -O2 -c modules/freesurround/vendor/kissfft/kiss_fft.c -o build/ci-test/freesurround/fft.o
& "$llvm/clang.exe" -O2 -c modules/freesurround/vendor/kissfft/kiss_fftr.c -o build/ci-test/freesurround/fftr.o
& "$llvm/clang++.exe" -std=c++20 -O2 -DTARGET_WINDOWS -DNSP_FS_WINDOW=480 -DNSP_FS_HALF_HOP -c modules/freesurround/vendor/FreeSurroundDecoder.cpp -o build/ci-test/freesurround/freesurround_decoder.o
& "$llvm/clang++.exe" -std=c++20 -O2 -DTARGET_WINDOWS -DNSP_FS_WINDOW=480 -DNSP_FS_HALF_HOP -c modules/freesurround/vendor/ChannelMaps.cpp -o build/ci-test/freesurround/channel_maps.o
& "$llvm/clang++.exe" -std=c++20 -O2 @warningFlags -DTARGET_WINDOWS -DNSP_FS_WINDOW=480 -DNSP_FS_HALF_HOP -isystem modules/freesurround/vendor modules/freesurround/test_fidelity.cpp modules/freesurround/freesurround.cpp build/ci-test/freesurround/freesurround_decoder.o build/ci-test/freesurround/channel_maps.o build/ci-test/freesurround/fft.o build/ci-test/freesurround/fftr.o -o build/ci-test/freesurround/test_fidelity.exe
./build/ci-test/freesurround/test_fidelity.exe

# 6. LSAC adapter Rust unit tests
cargo +1.97.1-x86_64-pc-windows-gnullvm test --lib --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/lsac-adapter/Cargo.toml --target-dir build/ci-test/lsac-adapter

# Binaural renderer and silent headphone contracts
cargo +1.97.1-x86_64-pc-windows-gnullvm test --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/Cargo.toml --target-dir build/ci-test/binaural-renderer
cargo +1.97.1-x86_64-pc-windows-gnullvm test --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/profile-windows/Cargo.toml --target-dir build/ci-test/profile-windows
cargo +1.97.1-x86_64-pc-windows-gnullvm test --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/vector/Cargo.toml --target-dir build/ci-test/vector
cargo +1.97.1-x86_64-pc-windows-gnullvm test --features force-portable --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/vector/Cargo.toml --target-dir build/ci-test/vector
cargo +1.97.1-x86_64-pc-windows-gnullvm test --lib --features nsp-vector/force-portable --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/Cargo.toml --target-dir build/ci-test/binaural-renderer

# Core checks the compiled x64 render path in the original, unstripped product DLL.
python tools/ci/Check-BinauralStack.py --dll build/nsp-product/runtime/release/nsp_croksor.dll --llvm-bin "$llvm"

# 7. Media Foundation decoder Rust unit tests (nsp-mf-decoder + bridge-family-dolby)
$env:HARLETTY_BUILD_OMNIPHONY_COMMIT = 'nsp-vendored-bridge-api-0.6.0'
cargo +1.97.1-x86_64-pc-windows-gnullvm test --lib --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/media-foundation/decoder/Cargo.toml --target-dir build/ci-test/media-foundation-decoder
cargo +1.97.1-x86_64-pc-windows-gnullvm test --lib --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/media-foundation/decoder/Cargo.toml --target-dir build/ci-test/media-foundation-decoder -p bridge-family-dolby

# 8. Release packaging Python unit tests (also runs on Linux in lint.yml)
python -m unittest discover -s tools/ci -p 'test_*.py' -v
```

Other individual contract suites:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/Test-ResolveLlvmBin.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/Test-MinHookSource.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/Test-DownloadSofaCatalog.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/Test-InvokePcmProfileCodegen.ps1 -Python (python -c "import sys; print(sys.executable)")
powershell.exe -NoProfile -ExecutionPolicy Bypass -File modules/semantic-separator/Test-StageOpenVinoRuntime.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File modules/native-capture/Test-BuildCaptureFixtures.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/ci/Test-PrepareWindows.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/ci/Test-InstallLayoutStage.ps1 -Python (python -c "import sys; print(sys.executable)")
cargo +1.97.1-x86_64-pc-windows-gnullvm test --config tools/aoip/cargo-official-index.toml --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/croksor/Cargo.toml --features aoip-output --target-dir build/ci-test/croksor
python modules/croksor/Test-GainReuse.py
python modules/croksor/Test-ZeroGain.py --kernel-only
cargo +1.97.1-x86_64-pc-windows-gnullvm test --config tools/aoip/cargo-official-index.toml --lib --no-run --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/croksor/Cargo.toml --target-dir build/ci-test/croksor-default
$env:NSP_RENDER_BRIDGE_TEST_DLL = "$PWD/build/nsp-product/runtime/release/nsp_croksor.dll"
./modules/zig-scheduler/Build.ps1 -TargetDirectory build/nsp-product -TestOnly  # omit -TestOnly if merula-scheduler.exe has not been built yet
$env:NSP_SCHEDULER_TEST_EXE = "$PWD/build/nsp-product/merula-scheduler.exe"
python modules/zig-scheduler/Test-Scheduler.py
python modules/zig-scheduler/Test-NativeLibrary.py --probe build/nsp-product/native_library_probe.exe --module build/backend-relocation-20261022/asio/NSP.AsioOutput.dll --runtime-dir build/backend-relocation-20261022/asio --report build/ci-logs/native-library.json
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/ci/Test-WebHostUser.ps1 -Python (python -c "import sys; print(sys.executable)") -HostExecutable $env:NSP_SCHEDULER_TEST_EXE
python modules/zig-scheduler/Test-PlaybackMigration.py --host $env:NSP_SCHEDULER_TEST_EXE --report build/ci-logs/playback-migration.json
python -m unittest discover -s modules/pipeline-init -p 'test_*.py' -v
python -m unittest discover -s modules/telemetry -p 'test_*.py' -v
python -m unittest discover -s modules/croksor -p 'test_*.py' -v
python -m unittest discover -s tools/edid-probe -p 'test_*.py' -v
python -m unittest discover -s modules/visualization-contract -p 'test_*.py' -v
python -m unittest discover -s tools/capture-profile -p 'test_pe_helpers.py' -v
python tools/endpoint-probe/Test-NativeSend.py
python tools/endpoint-probe/Test-NativeReceiver.py --receiver-dll build/nsp-product/receiver/release/nsp_native_receiver.dll
python tools/endpoint-probe/Test-Telemetry.py --dll build/nsp-product/runtime/release/nsp_croksor.dll
python modules/croksor/Test-RecordingIsolation.py --bridge build/nsp-product/runtime/release/nsp_croksor.dll --lira build/backend-relocation-20261022/lira/NSP.SpatialRenderer.dll --report build/ci-logs/recording-isolation.json
python tools/spatial-renderer/Test-Load.py build/backend-relocation-20261022/lira
python tools/capture-profile/test_extract.py
python tools/capture-profile/test_resolve.py
```

`./modules/zig-scheduler/Build.ps1` compiles `merula-scheduler.exe` in
`-O ReleaseSafe`, runs all Zig scheduler unit tests (including
`module_guard.zig`, `pcm_window_identity.zig`, `primary_election.zig`,
`signal_levels.zig`, and `lsac_filter.zig`)
through the unified `modules/zig-scheduler/tests_root.zig` entry point in a
single `-O Debug` binary (`scheduler-unit-tests.exe`), and compiles
`native_library_probe.exe` alongside `merula-scheduler.exe` unless `-SkipTests`
is passed. Pass `-TestOptimize ReleaseSafe` to run the unified Zig unit test
binary with `ReleaseSafe` optimization instead of the default `Debug` mode.
The script stores Zig global and local caches in `build/zig-cache` and
`build/zig-local-cache`, respectively. The elevated Windows ACL test in
`module_guard.zig` runs automatically when the shell is elevated (as in
`tools/ci/Test-Candidate.ps1`) and returns early on non-elevated shells.
`Test-NativeLibrary.py` requires
`build/backend-relocation-20261022/asio/NSP.AsioOutput.dll` (built by
`modules/audio-backends/Build.ps1`) and runs inside the elevated install-layout
stage when `tools/ci/Test-Candidate.ps1` is elevated. `Test-WebHostUser.ps1`
runs both `Test-WebHost.py` and `Test-PlaybackMigration.py` under a non-elevated
user token (run `Test-PlaybackMigration.py` standalone from a non-elevated
shell).

Node contract tests (cross-platform with Node 22):

```bash
(cd modules/visualization-frontend && npm run test:offline)
node --test modules/browser-identity/atomic-file.test.mjs modules/browser-identity/media-internals-cache.test.mjs modules/browser-identity/worker-agent.test.mjs
```

## Updating `docs/core-source-manifest.json`

Every tracked file in git (except `docs/core-source-manifest.json` itself) must
be listed in `docs/core-source-manifest.json` with its LF-normalized SHA-256
hash (`raw.replace(b'\r\n', b'\n')`).

Whenever you add, modify, or remove tracked files:

1. Register newly added repository/CI/documentation files with
   `"origin": "public-maintained"` and the current `"publicBaseRevision"`.
2. Refresh `"sha256"` entries for all modified tracked files.
3. Verify zero problems:

```bash
python tools/ci/Verify-Candidate.py
```

See also [CONTRIBUTING.md](CONTRIBUTING.md), [docs/development.md](docs/development.md),
and [docs/ci.md](docs/ci.md).
