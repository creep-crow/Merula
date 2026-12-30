# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Explicit EDID menu operation. No resident checks or automatic entry points.

Bind by the endpoint/monitor ContainerId, never by a friendly name. Only an
unambiguous active monitor with an exact present GPU parent may be written.
"""

import ctypes
import json
import os
import re
import uuid
import winreg as w
from pathlib import Path
import sys
from windows import ROOT, atomic, default_endpoint_com, ps
import edid

HT = ("DolbyAtmosForHomeTheater", "DTSXForHomeTheater")
PROPS = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render"
FORM = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},0"
ENUMERATOR = "{a45c254e-df1c-4efd-8020-67d146a850e0},24"
INSTANCE = "{b3f8fa53-0004-438e-9003-51a46e139bfc},2"
CONTAINER = "{8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c},2"


def eligible(form, enumerator, instance):
    return (
        form == 9
        and enumerator.upper() == "HDAUDIO"
        and instance.upper().startswith("{1}.HDAUDIO\\")
    )


def endpoint_binding(endpoint, previous=None):
    if not re.fullmatch(r"\{0\.0\.0\.00000000\}\.\{[0-9a-fA-F-]{36}\}", endpoint):
        raise ValueError("Invalid render endpoint identity")
    guid = endpoint.split(".")[-1]
    with w.OpenKey(w.HKEY_LOCAL_MACHINE, PROPS + "\\" + guid + "\\Properties") as key:
        form = w.QueryValueEx(key, FORM)[0]
        bus = w.QueryValueEx(key, ENUMERATOR)[0]
        instance = w.QueryValueEx(key, INSTANCE)[0]
        raw, kind = w.QueryValueEx(key, CONTAINER)
    if not eligible(form, bus, instance):
        raise ValueError("EDID is unavailable for this endpoint transport")
    if (
        kind != w.REG_BINARY
        or not isinstance(raw, bytes)
        or len(raw) != 24
        or raw[:8] != bytes.fromhex("4800000001000000")
    ):
        raise ValueError("Missing endpoint ContainerId evidence")
    container = uuid.UUID(bytes_le=raw[8:])
    if container.int in (0, (1 << 64) - 1):
        raise ValueError("Nonunique endpoint ContainerId")
    sys.path.insert(0, str(ROOT / "modules/pipeline-init"))
    from edid_probe import display_snapshot

    matches = []
    for monitor in display_snapshot():
        identity = monitor.get("registry_identity")
        if not monitor.get("active_in_desktop") or not identity:
            continue
        try:
            with w.OpenKey(
                w.HKEY_LOCAL_MACHINE,
                r"SYSTEM\CurrentControlSet\Enum\DISPLAY" + "\\" + identity,
            ) as key:
                value = w.QueryValueEx(key, "ContainerID")[0]
            if uuid.UUID(value) == container:
                matches.append(identity)
        except FileNotFoundError:
            continue
    matches = sorted(set(matches))
    if len(matches) != 1:
        raise ValueError(
            "Endpoint does not identify exactly one active monitor; no EDID written"
        )
    monitor = matches[0]
    if (
        isinstance(previous, dict)
        and isinstance(previous.get("monitor"), str)
        and previous["monitor"].lower() == monitor.lower()
        and isinstance(previous.get("adapter"), str)
        and previous["adapter"].upper().startswith("PCI\\")
    ):
        adapter = previous["adapter"]
    else:
        resolved = json.loads(
            ps(
                Path(__file__).with_name("Resolve-EdidAdapter.ps1"),
                "-MonitorInstance",
                monitor,
                timeout=30,
            )
        )
        if resolved["monitor"].lower() != monitor.lower() or not resolved[
            "adapter"
        ].upper().startswith("PCI\\"):
            raise ValueError("Invalid monitor/GPU binding")
        adapter = resolved["adapter"]
    return dict(
        endpoint=endpoint,
        container=str(container),
        monitor=monitor,
        adapter=adapter,
    )


def support(endpoint):
    batch = json.loads(
        ps(
            Path(__file__).with_name("Spatial-Format.ps1"),
            "-Action",
            "query-batch",
            "-Endpoint",
            endpoint,
            "-Formats",
            ",".join(HT),
        )
    )
    supported = batch.get("supported") or {}
    return {name: bool(supported[name]) for name in HT}


def wait_supported(endpoint, timeout_seconds=45, poll_interval_ms=1000):
    payload = json.loads(
        ps(
            Path(__file__).with_name("Spatial-Format.ps1"),
            "-Action",
            "wait-supported",
            "-Endpoint",
            endpoint,
            "-Formats",
            ",".join(HT),
            "-TimeoutSeconds",
            str(timeout_seconds),
            "-PollIntervalMs",
            str(poll_interval_ms),
            timeout=timeout_seconds + 15,
        )
    )
    raw_supported = payload.get("supported")
    supported = (
        {name: bool(raw_supported[name]) for name in HT}
        if isinstance(raw_supported, dict)
        else None
    )
    last_error = payload.get("lastQueryError")
    matched = bool(payload.get("matched")) or (
        supported is not None and any(supported.values())
    )
    return matched, supported, last_error


def check_default(endpoint):
    if os.name == "nt":
        current = default_endpoint_com(0)
    else:
        current = json.loads(
            ps(ROOT / "modules/pipeline-init/Get-DefaultRenderEndpoint.ps1")
        )["console"]
    if current.lower() != endpoint.lower():
        raise ValueError("Default render endpoint changed; no further EDID operation")


def enable(endpoint, output):
    output = Path(output).resolve()
    output.mkdir(parents=True, exist_ok=False)
    result = dict(
        endpoint=endpoint, verified=False, overrideApplied=False, reloaded=False
    )
    try:
        if not ctypes.windll.shell32.IsUserAnAdmin():
            raise PermissionError("Administrator required for EDID initialization")
        check_default(endpoint)
        before = support(endpoint)
        result["beforeSupport"] = before
        if any(before.values()):
            result.update(verified=True, alreadySupported=True)
            return result
        binding = endpoint_binding(endpoint)
        result["binding"] = binding
        transaction = output / "transaction"
        planned = edid.plan(
            endpoint,
            binding["monitor"],
            transaction,
            profile="both",
            binding=binding,
        )
        result["plan"] = str(transaction / "edid-plan.json")
        existing_override = (
            planned["oldBlock"] == planned["newBlock"]
            and planned.get("oldBlockHadOverride") is True
        )
        if planned["oldBlock"] == planned["newBlock"] and not existing_override:
            raise ValueError(
                "EDID already declares the requested formats; no useful override can be added"
            )
        check_default(endpoint)
        current_binding = endpoint_binding(endpoint, previous=binding)
        if current_binding != binding:
            raise ValueError("Device binding changed before apply")
        if existing_override:
            result["overrideApplied"] = False
            result["overrideAlreadyPresent"] = True
        else:
            edid.mutate(result["plan"], binding=current_binding)
            result["overrideApplied"] = True
        atomic(output / "result.json", result)
        ps(
            Path(__file__).with_name("Reload-Display.ps1"),
            "-InstanceId",
            binding["adapter"],
            timeout=60,
        )
        result["reloaded"] = True
        atomic(output / "result.json", result)
        verify_failure = (
            "EDID override was already present and display was reloaded, but HT capability did not become available; see retained transaction"
            if existing_override
            else "EDID was written but HT capability did not become available; see retained transaction"
        )
        try:
            matched, after, last_error = wait_supported(endpoint)
        except Exception as exc:
            result["lastQueryError"] = str(exc)
            raise RuntimeError(verify_failure) from exc
        if after is not None:
            result["afterSupport"] = after
        if last_error:
            result["lastQueryError"] = str(last_error)
        if not matched:
            raise RuntimeError(verify_failure)
        result["verified"] = True
        return result
    except Exception as exc:
        result["error"] = str(exc)
        return result
    finally:
        atomic(output / "result.json", result)
