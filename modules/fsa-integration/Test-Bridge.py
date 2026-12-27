# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Exercise actual FSA native/adapter IPC in an isolated user directory; no audio."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
base = ROOT / "build/fsa-bridge-tests"
base.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(dir=base) as directory:
    home = Path(directory)
    ini = home / "test.ini"
    scheduler = ROOT / "build/zig-scheduler/merula-scheduler.exe"
    ini.write_text(
        "[NSP]\nScheduler=Zig\nControlExecutable=%s\nPython=%s\n"
        % (scheduler, sys.executable),
        encoding="utf-16",
    )
    env = dict(os.environ, LOCALAPPDATA=str(home), PROGRAMDATA=str(home))
    candidate_homes = [home / "Merula" / "Runtime", home / "Merula"]
    try:
        subprocess.run(
            [str(ROOT / "build/fsa-integration/bin/nsp-ui-test.exe"), str(ini)],
            check=True,
            env=env,
            timeout=30,
        )
    finally:
        import time

        for backend_home in candidate_homes:
            if (backend_home / "runtime.json").exists():
                subprocess.run(
                    [
                        str(scheduler),
                        "request",
                        "--action",
                        "exit",
                        "--home",
                        str(backend_home),
                    ],
                    check=True,
                    capture_output=True,
                    env=env,
                    timeout=10,
                )
                # Exit acknowledges before serve loop closes the ownership handle.
                for _ in range(50):
                    if not (backend_home / "runtime.json").exists():
                        break
                    time.sleep(0.1)
