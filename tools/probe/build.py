"""Build probe.apk with the SDK command line tools."""
import os
import shutil
import sys
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "stage1"))
import lab  # noqa: E402

TOOLS = lab.SDK / "build-tools" / "36.0.0"
ANDROID_JAR = lab.SDK / "platforms" / "android-36" / "android.jar"
OUT = lab.DATA / "probe"
JDK = Path(os.environ["JAVA_HOME"]) / "bin"


def build():
    work = OUT / "work"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    raw, aligned, apk = work / "raw.apk", work / "aligned.apk", OUT / "probe.apk"
    lab.run([TOOLS / "aapt2.exe", "link", "-I", ANDROID_JAR,
             "--manifest", HERE / "AndroidManifest.xml", "-o", raw])
    lab.run([JDK / "javac.exe", "--release", "17", "-cp", ANDROID_JAR, "-d", work / "classes",
             HERE / "src" / "dev" / "litedroid" / "probe" / "Probe.java"])
    lab.run([TOOLS / "d8.bat", "--lib", ANDROID_JAR, "--min-api", "30", "--output", work,
             *(work / "classes").rglob("*.class")])
    with zipfile.ZipFile(raw, "a") as archive:
        archive.write(work / "classes.dex", "classes.dex")
    lab.run([TOOLS / "zipalign.exe", "-f", "4", raw, aligned])
    key = OUT / "debug.keystore"
    if not key.exists():
        lab.run([JDK / "keytool.exe", "-genkeypair", "-keystore", key, "-alias", "debug",
                 "-storepass", "android", "-keypass", "android", "-keyalg", "RSA",
                 "-validity", "10000", "-dname", "CN=litedroid debug"])
    lab.run([TOOLS / "apksigner.bat", "sign", "--ks", key, "--ks-pass", "pass:android",
             "--out", apk, aligned])
    return apk


if __name__ == "__main__":
    print(build())
