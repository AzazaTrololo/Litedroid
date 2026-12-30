"""Host-wide memory and CPU measurements that include guest work."""
import ctypes
import json
import statistics
import time

import lab

QUERY = ("Get-CimInstance Win32_PerfRawData_HvStats_HyperVHypervisorLogicalProcessor | "
         "Select-Object Name,PercentTotalRunTime,Timestamp_Sys100NS | ConvertTo-Json -Compress")


class _Status(ctypes.Structure):
    _fields_ = [("length", ctypes.c_ulong), ("load", ctypes.c_ulong)] + [
        (n, ctypes.c_ulonglong) for n in ("total", "available", "commit_limit", "commit_free",
                                          "virtual_total", "virtual_free", "extended")]


def memory():
    status = _Status()
    status.length = ctypes.sizeof(status)
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        raise ctypes.WinError()
    return {"available_mb": status.available / 1048576,
            "commit_mb": (status.commit_limit - status.commit_free) / 1048576}


def _read():
    rows = json.loads(lab.run(["powershell", "-NoProfile", "-Command", QUERY]))
    return {"stamp": int(rows[0]["Timestamp_Sys100NS"]),
            "run": {r["Name"]: int(r["PercentTotalRunTime"]) for r in rows}}


def cores_from(before, after):
    spent = sum(after["run"][n] - v for n, v in before["run"].items() if n != "_Total")
    return spent / (after["stamp"] - before["stamp"])


def busy_cores(seconds):
    before = _read()
    time.sleep(seconds)
    return cores_from(before, _read())


def summarize(rows):
    groups = {}
    for row in rows:
        groups.setdefault((row["runner"], row["count"]), []).append(row)
    return {key: {"runs": len(items), **{
        name: statistics.median(i[name] for i in items)
        for name, value in items[0].items()
        if name != "count" and isinstance(value, (int, float))}}
        for key, items in groups.items()}
