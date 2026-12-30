"""Build dress/looks.apk, the pattern of what Android has to know about a model.

Only needed after a change here: the result lies in the repository, because
who builds litedroid does not need the tools of Android.
"""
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
JDK = Path(os.environ["JAVA_HOME"]) / "bin"
RESULT = HERE.parents[1] / "crates" / "litedroid-engine" / "dress" / "looks.apk"


def build():
    work = lab.DATA / "looks"
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    lab.run([TOOLS / "aapt2.exe", "compile", "--dir", HERE / "res", "-o", work / "res.zip"])
    lab.run([TOOLS / "aapt2.exe", "link", "-I", ANDROID_JAR,
             "--manifest", HERE / "AndroidManifest.xml",
             "-o", work / "raw.apk", work / "res.zip"])
    # Nothing packed, so that the numbers can be written over in place.
    with zipfile.ZipFile(work / "raw.apk") as raw, zipfile.ZipFile(work / "open.apk", "w") as out:
        for name in raw.namelist():
            out.writestr(zipfile.ZipInfo(name), raw.read(name))
    lab.run([TOOLS / "zipalign.exe", "-f", "4", work / "open.apk", work / "aligned.apk"])
    # Android asks a file of its own image only who signed it. A key for once.
    key = work / "once.keystore"
    lab.run([JDK / "keytool.exe", "-genkeypair", "-keystore", key, "-alias", "once", "-storepass", "android",
             "-keypass", "android", "-keyalg", "EC", "-validity", "10000", "-dname", "CN=litedroid"])
    lab.run([TOOLS / "apksigner.bat", "sign", "--ks", key, "--ks-pass", "pass:android",
             "--v1-signing-enabled", "false", "--v3-signing-enabled", "false",
             "--v4-signing-enabled", "false", "--out", RESULT, work / "aligned.apk"])
    shutil.rmtree(work)
    return RESULT


if __name__ == "__main__":
    print(build())
