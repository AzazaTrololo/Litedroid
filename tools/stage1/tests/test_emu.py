import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import emu


class ConfigIniTest(unittest.TestCase):
    def test_contains_requested_hardware(self):
        spec = emu.Spec("t1", "android-37.2", "google_apis", 1080, 2400, 420, 2048, 2)
        lines = emu.config_ini(spec).splitlines()
        self.assertIn(r"image.sysdir.1=system-images\android-37.2\google_apis\x86_64" + "\\", lines)
        self.assertIn("hw.lcd.width=1080", lines)
        self.assertIn("hw.lcd.height=2400", lines)
        self.assertIn("hw.lcd.density=420", lines)
        self.assertIn("hw.ramSize=2048M", lines)
        self.assertIn("hw.cpu.ncore=2", lines)
        self.assertIn("hw.gpu.enabled=yes", lines)

    def test_rejects_unsafe_name(self):
        spec = emu.Spec("../x", "android-37.2", "google_apis", 1080, 2400, 420, 2048, 2)
        with self.assertRaises(ValueError):
            emu.create(spec)


if __name__ == "__main__":
    unittest.main()
