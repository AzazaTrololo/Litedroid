"""Paths and process helpers shared by the stage 1 experiments."""
import os
import shutil
import subprocess
from pathlib import Path

SDK = Path(os.environ["LOCALAPPDATA"]) / "Android" / "Sdk"
DATA = Path(os.environ.get("LITEDROID_DATA", str(Path(os.environ["LOCALAPPDATA"]) / "litedroid")))
AVD_HOME = DATA / "avd"
ADB = SDK / "platform-tools" / "adb.exe"
EMULATOR = SDK / "emulator" / "emulator.exe"
RESERVE_GB = 10


def run(args, timeout=60, check=True):
    """Run a command and return stdout+stderr as text."""
    done = subprocess.run(
        [str(a) for a in args], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, timeout=timeout, encoding="utf-8", errors="replace",
    )
    if check and done.returncode != 0:
        raise RuntimeError(f"{args} exited with {done.returncode}: {done.stdout.strip()}")
    return done.stdout


def require_space(path, need_gb):
    """Fail unless need_gb fits on the drive and RESERVE_GB still remains."""
    free_gb = shutil.disk_usage(Path(path).anchor).free / 1e9
    if free_gb < need_gb + RESERVE_GB:
        raise RuntimeError(f"need {need_gb} GB + {RESERVE_GB} GB reserve, only {free_gb:.1f} GB free")
