import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import props

SAMPLE = """# comment stays
ro.product.system.brand=google
ro.product.system.device=generic
ro.product.system.manufacturer=Google
ro.product.system.model=mainline
ro.product.system.name=mainline
ro.system.build.fingerprint=google/sdk_gphone64_x86_64/emu64xa:17/ABC.1/42:userdebug/dev-keys
ro.system.build.version.sdk=37
ro.build.product=emu64xa
ro.product.cpu.abi=x86_64
ro.product.locale=en-US
"""


class ApplyProfileTest(unittest.TestCase):
    def setUp(self):
        self.text = props.apply_profile(SAMPLE, props.PROFILES["pixel8"])
        self.values = props.parse(self.text)

    def test_identity_is_replaced(self):
        self.assertEqual(self.values["ro.product.system.model"], "Pixel 8")
        self.assertEqual(self.values["ro.product.system.device"], "shiba")
        self.assertEqual(self.values["ro.product.system.name"], "shiba")
        self.assertEqual(self.values["ro.build.product"], "shiba")

    def test_fingerprint_keeps_build_part(self):
        self.assertEqual(self.values["ro.system.build.fingerprint"],
                         "google/shiba/shiba:17/ABC.1/42:userdebug/dev-keys")

    def test_everything_else_is_untouched(self):
        self.assertTrue(self.text.startswith("# comment stays\n"))
        self.assertEqual(self.values["ro.product.cpu.abi"], "x86_64")
        self.assertEqual(self.values["ro.product.locale"], "en-US")
        self.assertEqual(self.values["ro.system.build.version.sdk"], "37")
        self.assertEqual(len(self.text.splitlines()), len(SAMPLE.splitlines()))

    def test_is_idempotent(self):
        self.assertEqual(props.apply_profile(self.text, props.PROFILES["pixel8"]), self.text)


if __name__ == "__main__":
    unittest.main()
