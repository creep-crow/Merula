# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Small Win32 helpers shared by resident controller and CLI."""

import ctypes as C
import json
import os
import secrets
import subprocess
import uuid
from ctypes import wintypes as W
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MOVEFILE_REPLACE_EXISTING = 0x1
MOVEFILE_WRITE_THROUGH = 0x8
_CLSID_MMDEVICE_ENUMERATOR = uuid.UUID("BCDE0395-E52F-467C-8E3D-C4579291692E").bytes_le
_IID_IMMDEVICE_ENUMERATOR = uuid.UUID("A95664D2-9614-4F35-A746-DE8DB63617E6").bytes_le
_CLSCTX_ALL = 0x17
_COINIT_MULTITHREADED = 0x0
_RPC_E_CHANGED_MODE = -2147417850
_ERENDER = 0
_EMULTIMEDIA = 1

if os.name == "nt":
    k = C.WinDLL("kernel32", use_last_error=True)
    k.OpenProcess.argtypes = [W.DWORD, W.BOOL, W.DWORD]
    k.OpenProcess.restype = W.HANDLE
    k.GetProcessTimes.argtypes = [W.HANDLE] + [C.POINTER(W.FILETIME)] * 4
    k.CloseHandle.argtypes = [W.HANDLE]
    k.GetTickCount64.restype = C.c_ulonglong
    k.GetExitCodeProcess.argtypes = [W.HANDLE, C.POINTER(W.DWORD)]
    k.GetExitCodeProcess.restype = W.BOOL
    k.MoveFileExW.argtypes = [W.LPCWSTR, W.LPCWSTR, W.DWORD]
    k.MoveFileExW.restype = W.BOOL
else:
    k = None


def creation(pid):
    h = k.OpenProcess(0x1000, False, pid)
    if not h:
        return None
    try:
        code = W.DWORD()
        if not k.GetExitCodeProcess(h, C.byref(code)) or code.value != 259:
            return None
        ts = [W.FILETIME() for _ in range(4)]
        if not k.GetProcessTimes(h, *[C.byref(t) for t in ts]):
            return None
        return ts[0].dwLowDateTime | (ts[0].dwHighDateTime << 32)
    finally:
        k.CloseHandle(h)


def run(args, timeout=15):
    p = subprocess.run(
        [str(a) for a in args],
        capture_output=True,
        text=True,
        encoding="utf8",
        errors="replace",
        timeout=timeout,
        creationflags=0x08000000,
    )
    if p.returncode:
        raise RuntimeError(
            f"{Path(str(args[0])).name} failed ({p.returncode}): {(p.stderr or p.stdout or '').strip()[-500:]}"
        )
    return p.stdout


def ps(script, *args, timeout=15):
    return run(
        [
            "powershell.exe",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            script,
            *args,
        ],
        timeout,
    )


def default_endpoint_com(role=_EMULTIMEDIA):
    if os.name != "nt":
        raise RuntimeError("Python COM endpoint query requires Windows")
    ole32 = C.WinDLL("ole32")
    ole32.CoInitializeEx.argtypes = [C.c_void_p, W.DWORD]
    ole32.CoInitializeEx.restype = C.c_long
    ole32.CoUninitialize.argtypes = []
    ole32.CoUninitialize.restype = None
    ole32.CoCreateInstance.argtypes = [
        C.c_void_p,
        C.c_void_p,
        W.DWORD,
        C.c_void_p,
        C.POINTER(C.c_void_p),
    ]
    ole32.CoCreateInstance.restype = C.c_long
    ole32.CoTaskMemFree.argtypes = [C.c_void_p]
    ole32.CoTaskMemFree.restype = None

    hr_init = ole32.CoInitializeEx(None, _COINIT_MULTITHREADED)
    should_uninit = hr_init >= 0
    if hr_init < 0 and hr_init != _RPC_E_CHANGED_MODE:
        raise OSError(hr_init, f"CoInitializeEx failed (0x{hr_init & 0xFFFFFFFF:08x})")
    enumerator = C.c_void_p()
    device = C.c_void_p()
    endpoint_ptr = C.c_void_p()
    release_fn = C.WINFUNCTYPE(C.c_ulong, C.c_void_p)
    try:
        clsid = C.create_string_buffer(_CLSID_MMDEVICE_ENUMERATOR, 16)
        iid = C.create_string_buffer(_IID_IMMDEVICE_ENUMERATOR, 16)
        hr = ole32.CoCreateInstance(
            C.byref(clsid), None, _CLSCTX_ALL, C.byref(iid), C.byref(enumerator)
        )
        if hr < 0 or not enumerator.value:
            raise OSError(
                hr,
                f"CoCreateInstance(MMDeviceEnumerator) failed (0x{hr & 0xFFFFFFFF:08x})",
            )
        enum_vtbl = C.cast(enumerator, C.POINTER(C.POINTER(C.c_void_p))).contents
        get_default = C.WINFUNCTYPE(
            C.c_long, C.c_void_p, C.c_int, C.c_int, C.POINTER(C.c_void_p)
        )(enum_vtbl[4])
        hr = get_default(enumerator, _ERENDER, role, C.byref(device))
        if hr < 0 or not device.value:
            raise OSError(
                hr, f"GetDefaultAudioEndpoint failed (0x{hr & 0xFFFFFFFF:08x})"
            )
        dev_vtbl = C.cast(device, C.POINTER(C.POINTER(C.c_void_p))).contents
        get_id = C.WINFUNCTYPE(C.c_long, C.c_void_p, C.POINTER(C.c_void_p))(dev_vtbl[5])
        hr = get_id(device, C.byref(endpoint_ptr))
        if hr < 0 or not endpoint_ptr.value:
            raise OSError(hr, f"IMMDevice::GetId failed (0x{hr & 0xFFFFFFFF:08x})")
        return C.wstring_at(endpoint_ptr.value)
    finally:
        if endpoint_ptr.value:
            ole32.CoTaskMemFree(endpoint_ptr)
        if device.value:
            dev_vtbl = C.cast(device, C.POINTER(C.POINTER(C.c_void_p))).contents
            release_fn(dev_vtbl[2])(device)
        if enumerator.value:
            enum_vtbl = C.cast(enumerator, C.POINTER(C.POINTER(C.c_void_p))).contents
            release_fn(enum_vtbl[2])(enumerator)
        if should_uninit:
            ole32.CoUninitialize()


def default_endpoint():
    if os.name == "nt":
        return default_endpoint_com(_EMULTIMEDIA)
    return json.loads(ps(ROOT / "modules/pipeline-init/Get-DefaultRenderEndpoint.ps1"))[
        "multimedia"
    ]


def winrt(endpoint):
    return "\\\\?\\SWD#MMDEVAPI#" + endpoint + "#{e6327cad-dcec-4949-ae8a-991e976a79d2}"


def atomic_bytes(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f"{path.name}.{os.getpid()}.{secrets.token_hex(8)}.tmp")
    created = False
    try:
        with open(tmp, "xb") as handle:
            created = True
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        if os.name == "nt" and k is not None:
            if not k.MoveFileExW(
                str(tmp),
                str(path),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            ):
                err = C.get_last_error()
                if hasattr(C, "WinError"):
                    raise C.WinError(err)
                raise OSError(err, f"MoveFileExW failed ({err})")
        else:
            os.replace(tmp, path)
    except BaseException:
        if created:
            try:
                tmp.unlink(missing_ok=True)
            except OSError:
                pass
        raise


def atomic(path, value):
    atomic_bytes(path, json.dumps(value, ensure_ascii=False, indent=2).encode("utf-8"))


def home():
    return Path(os.environ["LOCALAPPDATA"]) / "Merula/pipeline-init"
