# Public CI scope
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

The Windows workflow validates the cleaned public checkout using the current
`modules/` ownership and `tools/Build-Product.ps1` entry point. It is independent
of downstream development builds. Push and pull request validation runs on
public `main` and `alphadev`. Manual dispatch remains available, with read-only
repository permissions.

## Jobs and inputs

A fast Linux workflow (`.github/workflows/lint.yml`) runs two parallel jobs on
`ubuntu-latest` with commit-pinned actions and read-only permissions without
waiting for the Windows build, and also exposes `workflow_call` so release
workflows can reuse the same Linux lint and cross-platform test gate:

- `lint`: caches pip wheels keyed on `tools/ci/requirements-lint.txt`, installs
  pinned `pre-commit==4.7.0` with
  `python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-lint.txt`,
  runs `tools/ci` unit tests
  (`python -m unittest discover -s tools/ci -p 'test_*.py' -v`, including
  `test_workflow_pip_hashes.py` which verifies every workflow `pip install` uses
  `--require-hashes --only-binary=:all: --no-deps` and keeps
  `tools/ci/requirements-lsac-tests.txt` aligned with
  `modules/lsac-capture/upstreams.lock.json`, and
  `test_workflow_action_pins.py` which verifies every non-local `uses:` entry
  across `.github/workflows/*.yml` pins a full 40-character lowercase commit SHA
  with a trailing `# vX.Y.Z` version comment while allowing local `./` reusable
  workflow calls), Croksor ABI
  export tests
  (`python -m unittest discover -s modules/croksor -p 'test_abi_exports.py' -v`),
  validates `.github/workflows/*.yml` with `actionlint`, and runs
  `pre-commit run --all-files` (enforcing file hygiene, `ruff check`,
  `ruff format --check`, `biome-lint` for semantic JavaScript linting via root
  `biome.json`, `tools/Check-MarkdownEncoding.py`, `js-syntax-check` via
  `node --check` on first-party `.js`/`.mjs` files, and
  `tools/ci/Verify-Candidate.py`).
- `cross-platform-tests`: runs the five zero-dependency cross-platform suites
  (`python -m unittest discover` for `modules/croksor`, `tools/edid-probe`, and
  `modules/visualization-contract`; `NPM_CONFIG_UPDATE_NOTIFIER=false npm run
  test:offline` in `modules/visualization-frontend`; and
  `node --test modules/browser-identity/atomic-file.test.mjs`), then installs
  cached, hash-locked `numpy==2.5.4` via
  `python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-lsac-tests.txt`
  (keyed on `tools/ci/requirements-lsac-tests.txt` and matching
  `modules/lsac-capture/upstreams.lock.json`) and executes all 25 Python test
  modules in `modules/lsac-capture/tests/` via
  `PYTHONPATH=modules/lsac-capture python -m unittest discover -s
  modules/lsac-capture/tests -p 'test_*.py' -v` (skipping only the Windows
  `WinDLL` mutex ownership test in `modules/lsac-capture/tests/test_rig.py` on
  non-Windows).

The Windows workflow pins its actions by commit and prepares the recorded
LLVM-MinGW, Zig and Rust toolchains (including `rustfmt` and `clippy`), MinHook
and patched ROAR 1.1 sources. Cargo fetch and build use lockfiles and the same
registry configuration. Before building, `tools/ci/Lint-Windows.ps1` enforces
`cargo fmt --check`, `cargo clippy --all-targets --no-deps --locked --offline -- -D warnings`
on the first-party Cargo manifests (running both default features and
`--features aoip-output` on `modules/croksor/Cargo.toml`), `zig fmt --check`
on `modules/zig-scheduler` and `tools/asio-output/Test-HostAbi.zig`, and
PowerShell syntax checks on first-party `.ps1` scripts. First-party C and C++20
builds and test suites enforce `-Wall -Wextra -Werror` via
`tools/Get-NativeWarningFlags.ps1` (and `NATIVE_WARNING_FLAGS` in
`tools/asio-output/_asio_harness.py`), compiling vendored objects separately
without `-Werror` and passing third-party include directories via `-isystem`.
Builds then use their prepared offline cache. Local
equivalents for every CI check are documented in [AGENTS.md](../AGENTS.md).

The Windows build and release jobs cache pip wheels keyed on
`tools/ci/requirements-windows-schema.txt` and install `jsonschema==4.26.0` via
`python -m pip install --require-hashes --only-binary=:all: --no-deps -r tools/ci/requirements-windows-schema.txt`
for the same playback fixtures tested by the scheduler. To refresh any of the
three `tools/ci/requirements-*.txt` lockfiles when upgrading a pinned Python
tool, regenerate the affected file with `uv pip compile --universal --python-version 3.12 --generate-hashes`
(see [AGENTS.md](../AGENTS.md)), update `docs/core-source-manifest.json`, and
verify with `python -m unittest discover -s tools/ci -p 'test_*.py' -v` and
`python tools/ci/Verify-Candidate.py`. Similarly, when refreshing a pinned
GitHub Action across `.github/workflows/*.yml`, resolve the target release tag
to its full 40-character commit SHA, update the trailing `# vX.Y.Z` version
comment, refresh `docs/core-source-manifest.json`, and verify with
`python -m unittest discover -s tools/ci -p 'test_*.py' -v`,
`actionlint .github/workflows/*.yml`, and `python tools/ci/Verify-Candidate.py`
(see [AGENTS.md](../AGENTS.md)). The Binaural suite runs offline
renderer and profile tests. Core also reads the unstripped x64 Croksor DLL
with LLVM to check the combined first-party render stack against 16 KiB.
This static estimate includes the thread wrapper and render worker. It
excludes OS, runtime and external FFT frames, ingress polling and the separate
writer. See the [phase evidence](binaural/VALIDATION.md) for measured scope.

The job builds the core product, MFT, PCM, browser backend and WASAPI, then
FreeSurround 480/240. In `.github/workflows/windows-build.yml`,
`tools/Build-Product.ps1` is invoked with `-SkipCroksorTests` so it builds the
release `nsp_croksor.dll` (`--release --features aoip-output`) and executes the
offline Rust unit tests for `modules/native-receiver`, the FSA build-time tests
including headless `popup-test.exe` (leaving hardware-dependent
`profile-test.exe` unexecuted), and the synthetic Media Foundation binaries
`NspMixerTest.exe`, `NspQueueTest.exe`, and `NspRecoveryTest.exe` (leaving
hardware-dependent `NspMftTest.exe` and `NspSpatialTest.exe` unexecuted).
During `tools/ci/Test-Candidate.ps1` (invoked with `-ReuseBuiltScheduler` in
`windows-build.yml`), it runs the full Croksor unit and integration test suite
once with `--features aoip-output` under `[profile.test]` (`opt-level = 3`,
`debug-assertions = true`, `overflow-checks = true`, skipping the `#[ignore]`
external-model test) plus a focused default-feature library build check
(`cargo test --lib --no-run` in the isolated `build/ci-test/croksor-default`
target directory so `build/ci-test/croksor` is not invalidated), Zig unit tests
and `native_library_probe.exe` compilation via `-TestOnly` (reusing the prebuilt
`-O ReleaseSafe` `merula-scheduler.exe` and executing the unified
`modules/zig-scheduler/tests_root.zig` suite in `-O Debug` by default, with
`-TestOptimize ReleaseSafe` available for opt-in optimized unit test runs and
`build/zig-local-cache` cached alongside `build/zig-cache`), scheduler
lifecycle (`Test-Scheduler.py`), native ASIO loader (`Test-NativeLibrary.py`
inside the elevated install-layout stage, writing
`build/ci-logs/native-library.json`), and non-elevated web-host and playback
migration contracts (`Test-WebHostUser.ps1`, running `Test-WebHost.py` and
`Test-PlaybackMigration.py` and writing `build/ci-logs/playback-migration.json`),
the isolated `MediaFoundationDecoder` offline Rust suite (`nsp-mf-decoder` and
`bridge-family-dolby` unit tests, without `--features upstream-fixtures`),
Python `unittest` suites across `modules/pipeline-init`, `modules/telemetry`,
`modules/croksor`, `tools/edid-probe`, and `modules/visualization-contract`,
synthetic profile extraction, all offline frontend JavaScript tests via
`npm run test:offline` (including `test-contrast.js`, excluding
`test-navigation-fixture.js` and replay-dependent `test-spatial-pattern.js`),
and `node --test modules/browser-identity/atomic-file.test.mjs`.

In `.github/workflows/windows-build.yml`, the `rust-target-*` cache also
preserves `work/roar-product-1.1` and `build/ci-test/croksor-default`, keyed on
`tools/ci/Prepare-Windows.ps1`, `modules/croksor/patches/roar-1.1-validated.patch`,
Cargo lockfiles, and first-party Rust sources, while `tools/ci/Prepare-Windows.ps1`
keeps verified `work/roar-product-1.1` checkouts and their file timestamps intact
so Cargo reuses cached `aom-roar` and `nsp-croksor` artifacts on warm runs. The
offline differential DSP probe lives at `modules/croksor/examples/dsp_fixture.rs`
(`cargo run --example dsp_fixture`) rather than under `modules/croksor/tests/`.

Default-feature Croksor code is checked in `windows-build.yml` by
`tools/ci/Test-Candidate.ps1` (`cargo test --lib --no-run` in
`build/ci-test/croksor-default` with default features). Release-profile
(`--release --features aoip-output`) Croksor
behavior is exercised in `windows-build.yml` via the compiled release
`nsp_croksor.dll` (COFF export verification, `Check-BinauralStack.py`,
`Test-Scheduler.py`, and `Test-WebHostUser.ps1`), while full release-profile
Croksor tests (`cargo test --release --features aoip-output`) continue to run
in `.github/workflows/windows-release.yml` and standalone local
`tools/Build-Product.ps1` runs without `-SkipCroksorTests`.

It also runs the source/boundary (`tools/ci/Verify-Candidate.py`) and Markdown
checks before and after the build. In `.github/workflows/windows-build.yml`,
results and logs are retained in `build/ci-logs/` with read-only permissions
and no release is published.

## Tag-triggered release workflow

`.github/workflows/windows-release.yml` runs on `push` tags matching `v*` and
manual `workflow_dispatch` (with an optional `dry_run` boolean input, defaulting
to `true`). It keeps top-level permissions read-only (`contents: read`) and
splits work into four least-privilege jobs with all actions pinned to full
40-character commit SHAs:

- `static-lint` (reusable `.github/workflows/lint.yml` on `ubuntu-latest`,
  `contents: read`): runs the full static Linux lint suite before any Windows
  build or packaging begins, blocking downstream jobs on any lint or manifest
  failure.
- `build-and-package` (`windows-2022`, `needs: static-lint`, `contents: read`):
  runs source verification, pinned bootstrap
  (`tools/ci/Prepare-Windows.ps1 -Stage All`), native Windows linting
  (`tools/ci/Lint-Windows.ps1`), product and FreeSurround build, isolated
  contracts, and post-build manifest verification, then runs
  `tools/ci/Package-Release.py` to produce deterministic binary and
  corresponding-source ZIP archives plus `SHA256SUMS`, uploads them under a
  run-scoped artifact name (`release-bundle-<run_id>-<run_attempt>`), and
  exports the uploaded artifact name and ID as job outputs.
- `attest-release` (`ubuntu-latest`, `needs: build-and-package`,
  `contents: read`, `id-token: write`, `attestations: write`): downloads the
  staged artifact using the name exported by `build-and-package`, verifies
  `SHA256SUMS` via `sha256sum -c SHA256SUMS`, and attests both ZIP archives and
  `SHA256SUMS` with `actions/attest-build-provenance`. This job runs on both tag
  pushes and dry runs without ever requesting `contents: write`.
- `create-draft-release` (`ubuntu-latest`,
  `needs: [build-and-package, attest-release]`, `contents: write`): gated at the
  job level to `v*` tag pushes and manual `workflow_dispatch` runs on `v*` tags
  with `dry_run: false` (skipped completely on dry runs). Downloads the staged
  artifact, verifies `SHA256SUMS`, queries existing GitHub Releases (including
  drafts) for the release tag so re-runs fail safely instead of creating a
  duplicate draft, passes `--prerelease` when the tag includes a hyphenated
  SemVer prerelease identifier (after stripping any `+` build metadata), and
  creates a draft GitHub Release attaching both ZIP archives and `SHA256SUMS`.

Installer creation and audio hardware playback verification remain manual steps
outside hosted CI; see [release preparation](release.md).

Joint CPU/OpenVINO and inference models are outside this hosted job. The local
candidate full build additionally covered `-WasapiUpmix` using a prepared SDK.
Model availability, inference acceptance and device playback remain distinct.

## Verification status

The refreshed candidate completed the full local product build with MFT, PCM,
browser identity, WASAPI and CPU upmix. Local checks passed: 22 isolated
scheduler tests, 17 web-host contracts, 51 endpoint-preparation tests, 36
telemetry tests, synthetic CAB/MSU extraction and the selected frontend tests.
Zig units passed with one explicitly skipped fake-ASIO-ABI case. Two test-only
DLL paths were aligned with the actual product output; production algorithms
were not changed for those tests.

The subsequent shared-backend/frontend refresh passed the language and
configuration regressions and 18 web-host contracts for each of the default,
Chinese and unknown-language fallback cases. The public ORT CPU library built
with explicit development dependency paths. The shared Rust initialization
fallback fixture passed against the private implementation with identical
imported source. These checks leave the hosted inference scope unchanged.

The GitHub-hosted cold bootstrap, product build and isolated contracts passed
for implementation commit `c9b0eeb`; see the
[successful dev run](https://github.com/BestGreed/NativeSpatialPipe/actions/runs/44972768641).
Subsequent README and workflow-trigger edits leave the implementation unchanged.
Source checks, isolated contracts, device playback and installer acceptance
keep their own evidence.
