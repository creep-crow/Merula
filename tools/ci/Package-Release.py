"""Assemble deterministic Windows release archives, manifest, and SHA256SUMS."""

from __future__ import annotations

import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[2]
FIXED_ZIP_TIMESTAMP = (2020, 1, 1, 0, 0, 0)
ZIP_FILE_MODE = 0o644 << 16
VERSION_PATTERN = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$")
ROAR_VERSION = "1.2.1"

EXPECTED_BINARIES = (
    "build/nsp-product/merula-binaural-inspect.exe",
    "build/nsp-product/libunwind.dll",
    "build/native-hook-managed-v2/nsp_managed_hook_v2.dll",
    "build/native-hook-managed-v2/nsp_hook_control.exe",
    "build/native-capture/nsp_native_capture.dll",
    "build/native-send/nsp_native_send.dll",
    "build/capture-scheduler-normal/nsp_native_capture.dll",
    "build/capture-scheduler-mmcss/nsp_native_capture.dll",
    "build/nsp-product/receiver/release/nsp_native_receiver.dll",
    "build/nsp-product/receiver/release/libunwind.dll",
    "build/telemetry-meter/nsp_telemetry_meter.dll",
    "build/backend-relocation-20261022/lira/NSP.SpatialRenderer.dll",
    "build/backend-relocation-20261022/lira/libc++.dll",
    "build/backend-relocation-20261022/lira/libunwind.dll",
    "build/backend-relocation-20261022/asio/NSP.AsioOutput.dll",
    "build/backend-relocation-20261022/asio/libc++.dll",
    "build/backend-relocation-20261022/asio/libunwind.dll",
    "build/media-foundation/nsp_mf_decoder.dll",
    "build/media-foundation/libunwind.dll",
    "build/media-foundation/NspDolbyMft.dll",
    "build/media-foundation/NspMftRoute.dll",
    "build/media-foundation/MerulaMftRouteControl.exe",
    "build/pcm-capture-v1/NSP.PcmCapture.dll",
    "build/pcm-capture-v1/NSP.PcmIngress.dll",
    "build/pcm-capture-v1/libunwind.dll",
    "build/browser-identity-v1/Merula.BrowserIdentity.exe",
    "build/browser-identity-v1/libunwind.dll",
    "build/audio-backends/wasapi-exclusive-v1/NSP.WasapiOutput.dll",
    "build/audio-backends/wasapi-exclusive-v1/libunwind.dll",
    "build/nsp-product/runtime/release/nsp_croksor.dll",
    "build/nsp-product/runtime/release/libunwind.dll",
    "build/nsp-product/profiles/Merula-Stereo-48k.nbf",
    "build/nsp-product/merula-scheduler.exe",
    "build/fsa-integration/bin/Merula.exe",
    "build/fsa-integration/bin/NspDolbyMft.dll",
    "build/fsa-integration/bin/nsp_mf_decoder.dll",
    "build/fsa-integration/bin/libunwind.dll",
    "build/fsa-integration/bin/NspMftRoute.dll",
    "build/fsa-integration/bin/MerulaMftRouteControl.exe",
    "build/freesurround-mature480/NSP.FreeSurround.dll",
    "build/freesurround-mature480/libunwind.dll",
)

EXCLUDED_BINARY_DIR_PARTS = frozenset(
    {
        "deps",
        "incremental",
        ".fingerprint",
        "capture-fixture",
        "capture-fixture-delay",
        "capture-fixture-abi",
        "ci-logs",
    }
)
EXCLUDED_BINARY_SUFFIXES = frozenset({".obj", ".o", ".pdb", ".rlib"})
NOTICE_PREFIXES = ("LICENSE", "LICENSING", "NOTICE", "COPYING", "COPYRIGHT", "PATENTS")
ROOT_NOTICE_FILES = (
    "LICENSE",
    "COPYING",
    "MODIFICATIONS.md",
    "LICENSING.md",
    "NOTICE",
    "PATENTS",
    "THIRD_PARTY_NOTICES.md",
)


# Explicitly retain provenance records that do not start with LICENSE or NOTICE.
REQUIRED_NOTICES = (
    *ROOT_NOTICE_FILES,
    "licenses/MinHook-LICENSE.txt",
    "licenses/ROAR-LICENSE",
    "licenses/ROAR-PATENTS",
    "modules/browser-identity/extension-id.txt.NOTICE",
    "modules/zig-scheduler/playback.example.json.NOTICE",
    "modules/binaural-renderer/data/NOTICE-AUTOEQ.md",
    "modules/binaural-renderer/data/NOTICE-SADIE.md",
    "modules/binaural-renderer/data/NOTICE-RUST.md",
    "modules/binaural-renderer/data/LICENSE-SAF-DVF.txt",
    "modules/audio-backends/LICENSING.md",
    "modules/audio-backends/UPSTREAM-NOTICE",
    "modules/audio-backends/UPSTREAM-LICENSE",
    "modules/audio-backends/UPSTREAM-LICENSE-APACHE-2.0",
    "modules/audio-backends/UPSTREAM-LICENSING.md",
    "modules/audio-backends/UPSTREAM-THIRD-PARTY-NOTICES.md",
    "modules/audio-backends/third_party/libsamplerate/ORIGIN.txt",
    "modules/audio-backends/third_party/libsamplerate/LICENSE",
    "modules/audio-backends/third_party/asio/LICENSE.txt",
    "modules/freesurround/vendor/LICENSE.md",
    "modules/freesurround/vendor/kissfft/COPYING",
    "modules/fsa-integration/LICENSE",
    "modules/inferno-windows/NSP-INTEGRATION.md",
    "modules/inferno-windows/inferno_aoip/LICENSE",
    "modules/inferno-windows/inferno_aoip/LICENSE-GPL",
    "modules/inferno-windows/inferno_aoip/LICENSE-AGPL",
    "modules/media-foundation/LICENSING.md",
    "modules/media-foundation/decoder/vendor/ORIGINS.json",
    "modules/media-foundation/decoder/vendor/eac3/LICENSE",
    "modules/media-foundation/decoder/vendor/truehd/LICENSE",
    "modules/media-foundation/decoder/vendor/bridge_api/LICENSE",
    "modules/media-foundation/decoder/vendor/bridge-family-dolby/LICENSE",
    "modules/media-foundation/decoder/vendor/bridge-common/LICENSE",
)

# Keep the relative paths used by the scheduler. Never ship the builder's
# generated merula.ini, which contains absolute developer paths.
RUNTIME_FILES = (
    "contracts/output-layouts.json",
    "contracts/visualization/v0/schema.json",
    # The viewer fetches layout and silence on every startup, and these two
    # history windows in demo mode. Other contract fixtures are test-only.
    "contracts/visualization/v0/fixtures/layout.json",
    "contracts/visualization/v0/fixtures/silence.json",
    "contracts/visualization/v0/fixtures/history-partial-600.json",
    "contracts/visualization/v0/fixtures/history-silent-3600.json",
    "modules/visualization-contract/contract.py",
    "modules/zig-scheduler/Run-GameTelemetry.ps1",
    "modules/zig-scheduler/Download-SofaCatalog.ps1",
    "tools/zig-scheduler/Confirm-EndpointRestore.ps1",
    "modules/telemetry/standalone.py",
    "modules/telemetry/service.py",
    "modules/telemetry/engine.py",
    "modules/telemetry/soundscape.py",
    "modules/telemetry/layout_presets.py",
    "modules/telemetry/metering.py",
    "modules/telemetry/transport.py",
    "modules/browser-identity/agent.mjs",
    "modules/browser-identity/atomic-file.mjs",
    "modules/browser-identity/media-internals-cache.mjs",
    "modules/browser-identity/Inspect-Browser.ps1",
    "modules/browser-identity/extension-id.txt",
    "modules/browser-identity/extension/manifest.json",
    "modules/browser-identity/extension/worker.js",
    "modules/pipeline-init/pipeline.py",
    "modules/pipeline-init/windows.py",
    "modules/pipeline-init/manager.py",
    "modules/pipeline-init/model.py",
    "modules/pipeline-init/edid.py",
    "modules/pipeline-init/edid_menu.py",
    "modules/pipeline-init/edid_probe.py",
    "modules/pipeline-init/Spatial-Format.ps1",
    "modules/pipeline-init/Get-DefaultRenderEndpoint.ps1",
    "modules/pipeline-init/Reload-Display.ps1",
    "modules/pipeline-init/Resolve-EdidAdapter.ps1",
    "modules/pipeline-init/Probe.cs",
    "modules/pipeline-init/PrivateBlockProbe.cs",
    "tools/capture-profile/resolve.py",
    "tools/capture-profile/layout.py",
    "tools/capture-profile/pdb_symbols.py",
    "modules/fsa-integration/native/merula.example.ini",
    "modules/fsa-integration/Configure-Scheduler.ps1",
    "tools/Merula-PathGuard.ps1",
)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def validate_version(version: str) -> str:
    cleaned = version.strip()
    if not VERSION_PATTERN.fullmatch(cleaned):
        raise ValueError(f"Invalid release version string: {version!r}")
    return cleaned


def is_notice_filename(name: str) -> bool:
    upper = name.upper()
    return any(
        upper == prefix
        or upper.startswith(prefix + ".")
        or upper.startswith(prefix + "-")
        or upper.startswith(prefix + "_")
        for prefix in NOTICE_PREFIXES
    )


def is_forbidden_binary_archive_path(archive_path: str) -> bool:
    parts = Path(archive_path).parts
    if any(part in EXCLUDED_BINARY_DIR_PARTS for part in parts):
        return True
    name = parts[-1]
    lower = name.lower()
    if Path(lower).suffix in EXCLUDED_BINARY_SUFFIXES:
        return True
    if lower in {"nsp_fixture_host.exe", "nsp_fixture.dll"}:
        return True
    if lower.endswith(("-test.exe", "-tests.exe")) or (
        lower.startswith("test_") and lower.endswith(".exe")
    ):
        return True
    if (
        archive_path.startswith("build/nsp-product/web/")
        and (lower.startswith("test-") or lower.startswith("test_"))
        and lower.endswith(".js")
    ):
        return True
    return False


def verify_expected_binaries(root: Path) -> list[str]:
    missing = [rel for rel in EXPECTED_BINARIES if not (root / rel).is_file()]
    if missing:
        formatted = "\n  - ".join(missing)
        raise FileNotFoundError(f"Missing expected release binaries:\n  - {formatted}")
    return list(EXPECTED_BINARIES)


def list_tracked_files(root: Path) -> list[str]:
    raw = subprocess.check_output(["git", "ls-files", "-z"], cwd=root).decode("utf-8")
    tracked = []
    for name in filter(None, raw.split("\0")):
        if (root / name).is_file():
            tracked.append(Path(name).as_posix())
    return sorted(set(tracked))


def collect_directory_entries(
    base_dir: Path,
    archive_prefix: str,
    *,
    exclude_git: bool = False,
    file_filter=None,
) -> dict[str, Path]:
    if not base_dir.is_dir():
        raise FileNotFoundError(f"Required directory is missing: {base_dir}")
    entries: dict[str, Path] = {}
    for path in sorted(base_dir.rglob("*")):
        if not path.is_file():
            continue
        rel = path.relative_to(base_dir)
        if exclude_git and ".git" in rel.parts:
            continue
        if file_filter is not None and not file_filter(rel, path):
            continue
        archive_path = (Path(archive_prefix) / rel).as_posix()
        entries[archive_path] = path
    return entries


def verify_roar_source(product: Path) -> None:
    # A cache directory name alone cannot distinguish an unpacked upstream
    # release from the patched crate used by Croksor.
    with (product / "Cargo.toml").open("rb") as manifest:
        crate = tomllib.load(manifest)
    package = crate.get("package", {})
    if (
        package.get("name") != "aom-roar"
        or package.get("version") != ROAR_VERSION
        or "nsp-olr-batch-experiment" not in crate.get("features", {})
    ):
        raise ValueError(f"Expected patched ROAR {ROAR_VERSION} under: {product}")
    for required in ("src/lib.rs", "PATENTS", "LICENSE"):
        path = product / required
        if not path.is_file():
            raise FileNotFoundError(f"Missing ROAR source file: {path}")


def collect_llvm_notices(llvm_bin: Path, archive_prefix: str) -> dict[str, Path]:
    llvm_root = llvm_bin.parent
    if not llvm_root.is_dir():
        raise FileNotFoundError(f"LLVM-MinGW directory is missing: {llvm_root}")
    entries = collect_directory_entries(
        llvm_root,
        archive_prefix,
        file_filter=lambda _rel, path: is_notice_filename(path.name),
    )
    if not entries:
        raise FileNotFoundError(
            f"No LLVM-MinGW runtime notice files found under: {llvm_root}"
        )
    return entries


def collect_cargo_notices(
    cargo_home: Path,
) -> tuple[dict[str, Path], list[dict[str, str]]]:
    cargo_src = cargo_home / "registry" / "src"
    if not cargo_src.is_dir():
        raise FileNotFoundError(
            f"Cargo registry source directory is missing: {cargo_src}"
        )
    notices: dict[str, Path] = {}
    crates: list[dict[str, str]] = []
    for index_dir in sorted(p for p in cargo_src.iterdir() if p.is_dir()):
        for crate_dir in sorted(p for p in index_dir.iterdir() if p.is_dir()):
            crate_notices = []
            for path in sorted(crate_dir.rglob("*")):
                if not path.is_file():
                    continue
                if is_notice_filename(path.name):
                    rel = path.relative_to(cargo_src)
                    archive_path = (Path("notices/cargo") / rel).as_posix()
                    notices[archive_path] = path
                    crate_notices.append(archive_path)
            crates.append(
                {
                    "registry": index_dir.name,
                    "crate": crate_dir.name,
                    "notices": crate_notices,
                }
            )
    if not crates:
        raise FileNotFoundError(
            f"No resolved Cargo registry crates found under: {cargo_src}"
        )
    return notices, crates


def collect_module_notices(root: Path, tracked_files: list[str]) -> dict[str, Path]:
    entries: dict[str, Path] = {}
    for rel in tracked_files:
        path = root / rel
        if rel in REQUIRED_NOTICES or rel.startswith("licenses/"):
            entries[rel] = path
            continue
        parts = Path(rel).parts
        if rel.startswith("modules/") and "test" not in parts and "tests" not in parts:
            if is_notice_filename(path.name):
                entries[rel] = path
    return entries


def write_deterministic_zip(
    zip_path: Path,
    file_entries: dict[str, Path],
    extra_bytes: dict[str, bytes],
    manifest_meta: dict[str, object],
) -> dict[str, str]:
    all_paths = sorted(set(file_entries) | set(extra_bytes))
    manifest_files: dict[str, str] = {}
    for archive_path in all_paths:
        if archive_path in extra_bytes:
            manifest_files[archive_path] = sha256_bytes(extra_bytes[archive_path])
        else:
            manifest_files[archive_path] = sha256_file(file_entries[archive_path])

    manifest_payload = dict(manifest_meta)
    manifest_payload["files"] = manifest_files
    manifest_bytes = (
        json.dumps(manifest_payload, indent=2, sort_keys=True) + "\n"
    ).encode("utf-8")

    all_entries = dict(extra_bytes)
    all_entries["RELEASE-MANIFEST.json"] = manifest_bytes

    zip_path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(
        zip_path, mode="w", compression=zipfile.ZIP_DEFLATED, compresslevel=9
    ) as archive:
        for archive_path in sorted(set(file_entries) | set(all_entries)):
            info = zipfile.ZipInfo(filename=archive_path, date_time=FIXED_ZIP_TIMESTAMP)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = ZIP_FILE_MODE
            if archive_path in all_entries:
                data = all_entries[archive_path]
            else:
                data = file_entries[archive_path].read_bytes()
                # The manifest may sort before the payload. Check the exact
                # bytes going into the archive against the earlier pass.
                if sha256_bytes(data) != manifest_files[archive_path]:
                    raise ValueError(
                        f"Release input changed while packaging: {archive_path}"
                    )
            archive.writestr(
                info, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9
            )
    return manifest_files


def _publish_release(files: list[Path], output_dir: Path) -> None:
    # The staged files and backups live on the destination volume. Restore
    # earlier entries if a later replacement fails (e.g. a locked ZIP).
    with ExitStack() as rollback:
        for staged in files:
            dest = output_dir / staged.name
            if dest.is_file():
                previous = staged.with_name(staged.name + ".previous")
                dest.replace(previous)
                rollback.callback(previous.replace, dest)
                staged.replace(dest)
            else:
                staged.replace(dest)
                rollback.callback(dest.unlink, missing_ok=True)
        rollback.pop_all()


def package_release(
    root: Path,
    output_dir: Path,
    version: str,
    commit: str,
    run_id: str,
    cargo_home: Path,
    llvm_bin: Path,
) -> dict[str, object]:
    version = validate_version(version)
    expected = verify_expected_binaries(root)
    tracked_files = list_tracked_files(root)

    tracked = set(tracked_files)
    missing = [
        name
        for name in (*REQUIRED_NOTICES, *RUNTIME_FILES)
        if name not in tracked or not (root / name).is_file()
    ]
    if missing:
        raise FileNotFoundError("Missing release inputs: " + ", ".join(missing))

    # Validate the matching external sources before publishing either archive.
    source_files: dict[str, Path] = {rel: root / rel for rel in tracked_files}
    roar_product = f"roar-product-{ROAR_VERSION}"
    verify_roar_source(root / "work" / roar_product)
    for dep_name in ("minhook", roar_product):
        dep_dir = root / "work" / dep_name
        dep_entries = collect_directory_entries(
            dep_dir, f"work/{dep_name}", exclude_git=True
        )
        if not dep_entries:
            raise FileNotFoundError(f"No source files found under: {dep_dir}")
        source_files.update(dep_entries)

    # 1. Assemble binary ZIP entries
    binary_files: dict[str, Path] = {}
    for rel in (*expected, *RUNTIME_FILES):
        binary_files[rel] = root / rel

    web_dir = root / "build/nsp-product/web"
    web_entries = collect_directory_entries(
        web_dir,
        "build/nsp-product/web",
        file_filter=lambda rel, path: (
            not (
                (
                    path.name.lower().startswith("test-")
                    or path.name.lower().startswith("test_")
                )
                and path.suffix.lower() == ".js"
            )
        ),
    )
    if not web_entries:
        raise FileNotFoundError(f"No web assets found under: {web_dir}")
    binary_files.update(web_entries)

    profiles_dir = root / "build/nsp-product/profiles"
    profile_entries = collect_directory_entries(
        profiles_dir, "build/nsp-product/profiles"
    )
    if not profile_entries:
        raise FileNotFoundError(f"No profile files found under: {profiles_dir}")
    binary_files.update(profile_entries)

    binary_files.update(collect_module_notices(root, tracked_files))
    missing_notices = sorted(set(REQUIRED_NOTICES) - binary_files.keys())
    if missing_notices:
        raise ValueError("Missing binary notices: " + ", ".join(missing_notices))
    binary_files.update(collect_llvm_notices(llvm_bin, "notices/llvm-mingw"))

    cargo_notices, resolved_crates = collect_cargo_notices(cargo_home)
    binary_files.update(cargo_notices)

    binary_extra: dict[str, bytes] = {
        "notices/cargo-dependencies.json": (
            json.dumps({"crates": resolved_crates}, indent=2, sort_keys=True) + "\n"
        ).encode("utf-8"),
    }

    forbidden = [
        p
        for p in sorted(set(binary_files) | set(binary_extra))
        if is_forbidden_binary_archive_path(p)
    ]
    if forbidden:
        raise ValueError(
            "Forbidden files matched binary release archive: " + ", ".join(forbidden)
        )

    # 2. Assemble corresponding source ZIP entries
    cargo_src = cargo_home / "registry" / "src"
    cargo_src_entries = collect_directory_entries(cargo_src, "dependency-sources/cargo")
    if not cargo_src_entries:
        raise FileNotFoundError(f"No Cargo registry sources found under: {cargo_src}")
    source_files.update(cargo_src_entries)

    source_files.update(
        collect_llvm_notices(llvm_bin, "dependency-sources/llvm-runtime-notices")
    )

    # 3. Stage the pair together. A late input change must never replace an
    # earlier successful release or expose an orphaned binary archive.
    binary_zip_name = f"Merula-{version}-windows-x64.zip"
    source_zip_name = f"Merula-{version}-corresponding-source.zip"
    common = {
        "product": "Merula",
        "commit": commit,
        "runId": run_id,
        "version": version,
    }
    output_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output_dir, prefix=".merula-release-") as tmp:
        binary_zip_path = Path(tmp) / binary_zip_name
        source_zip_path = Path(tmp) / source_zip_name
        binary_manifest_files = write_deterministic_zip(
            binary_zip_path,
            binary_files,
            binary_extra,
            {
                **common,
                "archiveType": "windows-x64",
                "correspondingSource": source_zip_name,
            },
        )
        source_manifest_files = write_deterministic_zip(
            source_zip_path,
            source_files,
            {},
            {**common, "archiveType": "corresponding-source"},
        )
        # Match by input path. Cargo and LLVM notices have different archive
        # names in the binary and corresponding source distributions.
        shared = {
            path: binary_manifest_files[name] for name, path in binary_files.items()
        }
        for name, path in source_files.items():
            if path in shared and shared[path] != source_manifest_files[name]:
                raise ValueError(f"Release input changed between archives: {name}")

        archives = sorted([binary_zip_path, source_zip_path], key=lambda p: p.name)
        digests = {path.name: sha256_file(path) for path in archives}
        sums_path = Path(tmp) / "SHA256SUMS"
        sums_path.write_text(
            "".join(f"{digest}  {name}\n" for name, digest in digests.items()),
            encoding="utf-8",
            newline="\n",
        )
        _publish_release([*archives, sums_path], output_dir)

    return {
        "version": version,
        "commit": commit,
        "runId": run_id,
        "binaryArchive": binary_zip_name,
        "binaryFileCount": len(binary_manifest_files) + 1,
        "sourceArchive": source_zip_name,
        "sourceFileCount": len(source_manifest_files) + 1,
        "checksumsFile": sums_path.name,
        "sha256": digests,
    }


def resolve_commit(root: Path, explicit: str | None) -> str:
    if explicit:
        return explicit.strip()
    env_sha = os.environ.get("GITHUB_SHA", "").strip()
    if env_sha:
        return env_sha
    return (
        subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root)
        .decode("utf-8")
        .strip()
    )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root", type=Path, default=ROOT, help="Repository root directory"
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=None,
        help="Output directory (default: <root>/build/release)",
    )
    parser.add_argument(
        "--version",
        default=os.environ.get("RELEASE_VERSION", ""),
        help="Release version string",
    )
    parser.add_argument(
        "--commit",
        default=None,
        help="Git commit SHA (default: GITHUB_SHA or git rev-parse HEAD)",
    )
    parser.add_argument(
        "--run-id",
        default=os.environ.get("GITHUB_RUN_ID", "local"),
        help="CI run identifier",
    )
    parser.add_argument(
        "--cargo-home", type=Path, default=None, help="Cargo home directory"
    )
    parser.add_argument(
        "--llvm-bin", type=Path, default=None, help="LLVM-MinGW bin directory"
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    root = args.root.resolve()
    output_dir = (args.output_dir or (root / "build/release")).resolve()
    cargo_home = (
        args.cargo_home
        or Path(os.environ.get("CARGO_HOME") or (root / "work/rust/cargo"))
    ).resolve()
    llvm_bin = (
        args.llvm_bin
        or Path(
            os.environ.get("NSP_LLVM_BIN")
            or (
                root
                / "work/rust-bootstrap/llvm-fast/llvm-mingw-20261006-ucrt-x86_64/bin"
            )
        )
    ).resolve()
    commit = resolve_commit(root, args.commit)
    version = args.version or f"dev-{commit[:7]}"

    summary = package_release(
        root=root,
        output_dir=output_dir,
        version=version,
        commit=commit,
        run_id=str(args.run_id),
        cargo_home=cargo_home,
        llvm_bin=llvm_bin,
    )
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
