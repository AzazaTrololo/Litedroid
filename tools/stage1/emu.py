"""Create, boot and stop emulator instances owned by the experiments."""
import argparse
import os
import re
import subprocess
import time
from dataclasses import dataclass

import lab

NAME = re.compile(r"[a-z0-9][a-z0-9-]{0,30}")


@dataclass(frozen=True)
class Spec:
    name: str
    api: str
    tag: str
    width: int
    height: int
    density: int
    ram_mb: int
    cores: int


def config_ini(spec):
    values = {
        "AvdId": spec.name,
        "abi.type": "x86_64",
        "hw.cpu.arch": "x86_64",
        "hw.cpu.ncore": spec.cores,
        "hw.ramSize": f"{spec.ram_mb}M",
        "hw.gpu.enabled": "yes",
        "hw.gpu.mode": "host",
        "hw.keyboard": "yes",
        "hw.lcd.width": spec.width,
        "hw.lcd.height": spec.height,
        "hw.lcd.density": spec.density,
        "disk.dataPartition.size": "6G",
        "image.sysdir.1": f"system-images\\{spec.api}\\{spec.tag}\\x86_64\\",
        "tag.id": spec.tag,
    }
    return "".join(f"{k}={v}\n" for k, v in values.items())


def create(spec):
    if not NAME.fullmatch(spec.name):
        raise ValueError(f"bad instance name: {spec.name!r}")
    image = lab.SDK / "system-images" / spec.api / spec.tag / "x86_64"
    if not (image / "system.img").is_file():
        raise RuntimeError(f"system image is not installed: {image}")
    lab.require_space(lab.DATA, 8)
    folder = lab.AVD_HOME / f"{spec.name}.avd"
    folder.mkdir(parents=True)  # refuses to overwrite an existing instance
    (folder / "config.ini").write_text(config_ini(spec), encoding="utf-8")
    (lab.AVD_HOME / f"{spec.name}.ini").write_text(
        f"avd.ini.encoding=UTF-8\npath={folder}\ntarget={spec.api}\n", encoding="utf-8")


class Emulator:
    def __init__(self, name, port, writable=False, snapshot=False, extra=()):
        self.name, self.port = name, port
        self.serial = f"emulator-{port}"
        self.args = [str(lab.EMULATOR), "-avd", name, "-port", str(port), "-no-window",
                     "-no-audio", "-no-boot-anim", "-gpu", "host"]
        if writable:
            self.args.append("-writable-system")
        if not snapshot:
            self.args.append("-no-snapshot")
        self.args.extend(extra)
        self.process = None

    def start(self):
        env = dict(os.environ, ANDROID_AVD_HOME=str(lab.AVD_HOME), ANDROID_SDK_ROOT=str(lab.SDK))
        logs = lab.DATA / "logs"
        logs.mkdir(parents=True, exist_ok=True)
        self.log_path = logs / f"{self.name}-{time.strftime('%Y%m%d-%H%M%S')}.log"
        with open(self.log_path, "wb") as log:
            self.process = subprocess.Popen(self.args, env=env, stdin=subprocess.DEVNULL,
                                            stdout=log, stderr=subprocess.STDOUT)
        self.started = time.monotonic()

    def adb(self, *args, timeout=60, check=True):
        return lab.run([lab.ADB, "-s", self.serial, *args], timeout=timeout, check=check)

    def boot_id(self):
        return self.adb("shell", "cat /proc/sys/kernel/random/boot_id").strip()

    def wait_boot(self, timeout=300, not_boot_id=None):
        """Wait for Android to answer; return seconds since start()."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise RuntimeError(f"emulator exited early, see {self.log_path}")
            try:
                ready = self.adb("shell", "getprop sys.boot_completed").strip() == "1"
                if ready and "package:" in self.adb("shell", "pm path android"):
                    if not_boot_id is None or self.boot_id() != not_boot_id:
                        return time.monotonic() - self.started
            except (RuntimeError, subprocess.TimeoutExpired):
                pass
            time.sleep(0.5)
        raise TimeoutError(f"{self.name} did not boot in {timeout}s, see {self.log_path}")

    def reboot(self):
        before = self.boot_id()
        self.adb("reboot", check=False)
        self.wait_boot(not_boot_id=before)

    def stop(self):
        if self.process is None or self.process.poll() is not None:
            return
        self.adb("emu", "kill", check=False)
        try:
            self.process.wait(timeout=90)
        except subprocess.TimeoutExpired:
            # Only the process tree this object started.
            lab.run(["taskkill", "/PID", self.process.pid, "/T", "/F"], check=False)
            raise RuntimeError(f"{self.name} had to be killed")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description="Boot a throwaway instance once")
    cli.add_argument("--api", default="android-37.2")
    opts = cli.parse_args()
    name = "s1-smoke-" + opts.api.replace("android-", "").replace(".", "-")
    if not (lab.AVD_HOME / f"{name}.avd").exists():
        create(Spec(name, opts.api, "google_apis", 1080, 2400, 420, 2048, 2))
    phone = Emulator(name, 5580)
    phone.start()
    try:
        print(f"boot: {phone.wait_boot():.1f}s")
        for prop in ("ro.build.version.release", "ro.build.version.sdk", "ro.build.type"):
            print(prop, "=", phone.adb("shell", "getprop " + prop).strip())
        print(phone.adb("shell", "grep MemTotal /proc/meminfo").strip())
        print(phone.adb("shell", "dumpsys SurfaceFlinger | grep -m1 'GLES:'").strip())
    finally:
        phone.stop()
