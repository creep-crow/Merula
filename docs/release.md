# Merula release preparation
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

The Windows ZIP is a developer staging archive. Use a new directory, an x64 Python interpreter, and the prerequisites in the [build guide](build.md). Avoid using a Windows Store execution alias as the Python host. A child service can outlive the launcher during shutdown. Use the interpreter path printed by `python -c "import sys;print(sys.executable)"`.

## Desktop identity

The entry point is `build/fsa-integration/bin/Merula.exe`. The tray reads `build/fsa-integration/merula.ini`. To configure a new staging tree run these commands from the extracted root. They create a fresh INI only if missing. The builder's paths are never shipped.

```powershell
$ini = 'build/fsa-integration/merula.ini'
if (-not (Test-Path -LiteralPath $ini)) {
    Copy-Item -LiteralPath 'modules/fsa-integration/native/merula.example.ini' -Destination $ini
}
$pythonExe = python -c "import sys; print(sys.executable)"
./modules/fsa-integration/Configure-Scheduler.ps1 -Configuration $ini -TelemetryPython $pythonExe
```

The scheduler is `merula-scheduler.exe`. The default home is %LOCALAPPDATA%/Merula. The tray uses the Merula Run value, MerulaWindow, a Local\Merula mutex and creep-crow.Merula AppUserModelID. The control service, telemetry, desktop web host, standalone preview and optional browser extension use 8865, 8866, 8867, 8870 and 8884. The Media Foundation class is {173E4427-2284-4AF4-8930-CEEF38EF8425}. Keep system format GUIDs and existing DSP ABI names unchanged. Stop upstream sessions before using the same capture device. Do not copy upstream startup entries, playback paths or MFT registrations.

## Tag-triggered staged release workflow

Pushing a version tag matching `v*` triggers `.github/workflows/windows-release.yml`
to produce a draft GitHub Release (automatically marked as a prerelease when
the tag contains a hyphenated SemVer prerelease identifier such as
`v0.1.0-preview.3`) containing three verifiable staging assets:

- `Merula-<version>-windows-x64.zip`: deterministic binary staging
  archive with verified production DLLs and EXEs, `build/nsp-product/web`
  runtime assets, `build/nsp-product/profiles`, `RELEASE-MANIFEST.json`, and
  required runtime/third-party notices (excluding compiler intermediates, test
  fixtures, and developer logs).
- `Merula-<version>-corresponding-source.zip`: deterministic
  corresponding source archive containing tracked repository source, pinned
  `work/minhook`, patched `work/roar-product-1.2.1`, resolved Cargo registry
  sources, and third-party license texts.
- `SHA256SUMS`: standard SHA-256 digest list for both ZIP archives.

The corresponding-source ZIP includes the ROAR sources used by Cargo and
the [seven patches](../modules/croksor/patches/README.md) in the Merula tree.
It excludes the original `work/roar-1.2.1` cache and Git metadata. Before
writing either ZIP, the packager checks for the `aom-roar` 1.2.1 manifest,
the `nsp-olr-batch-experiment` feature and `src/lib.rs`. The build performs
the separate full-tree and patch reversal checks.

To reproduce those checks, keep the extracted source for comparison.
In a separate clean checkout of the commit in `RELEASE-MANIFEST.json`,
follow the [Windows build guide](build.md) to regenerate both ROAR Git
checkouts. Compare the paths and SHA-256 digests under
`work/roar-product-1.2.1/` with the source manifest's `files` map,
excluding `.git/`. The standalone build expects checkout metadata for
this verification.

Both ZIP archives and `SHA256SUMS` are attested with GitHub build provenance
(`actions/attest-build-provenance`). Before attaching an installer or
distributing a downloaded bundle, verify both the digest and provenance:

```bash
sha256sum -c SHA256SUMS
gh attestation verify Merula-<version>-windows-x64.zip --repo <owner>/<repo>
gh attestation verify Merula-<version>-corresponding-source.zip --repo <owner>/<repo>
```

The workflow creates a **draft** GitHub Release only and automatically passes
`--prerelease` whenever the tag includes a SemVer prerelease identifier after
`-` (ignoring any `+` build metadata). Maintainers attach the separately built
formal installer and complete hardware playback checks before publishing. A
manual `workflow_dispatch` run with `dry_run=true` executes the full build,
test, packaging, hashing, and attestation pipeline without creating a GitHub
Release.


## Publication checks

1. Check the commit and all hashes in both manifests. Confirm that the declared corresponding source is available from the same download page. Rebuild from the intended source set and verify all required component sources, license texts, scripts and third-party notices. Check the dependency inventory for omissions and review any external artwork, model, codec or patent requirements.
2. Test the actual delivery on a clean Windows machine, including first run, audio routing, safe shutdown, upgrades, uninstall and coexistence with upstream settings. Publish measured hardware results separately from isolated tests.
3. If adding an installer, use a distinct Merula application ID and uninstall key, limit changes to Merula-owned paths and include the installation scripts in the matching source package.
4. Confirm the GitHub Release prerelease status before publishing so preview or release-candidate tags are marked as prereleases and not promoted as the latest stable release.
