import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import props
import ramdisk


class RamdiskTest(unittest.TestCase):
    def test_archive_holds_file_and_parent_folders(self):
        data = ramdisk.cpio({"system/etc/x.prop": b"a=1\n"})
        self.assertEqual(len(data) % 4, 0)
        names = [n for n, _ in ramdisk.entries(data)]
        self.assertEqual(names, ["system", "system/etc", "system/etc/x.prop", "TRAILER!!!"])
        self.assertEqual(dict(ramdisk.entries(data))["system/etc/x.prop"], b"a=1\n")

    def test_lz4_block_is_only_literals(self):
        for size in (1, 14, 15, 270, 5000):
            raw = bytes(i % 251 for i in range(size))
            packed = ramdisk.lz4_legacy(raw)
            magic, length = struct.unpack("<II", packed[:8])
            block = packed[8:]
            self.assertEqual((magic, length), (0x184C2102, len(block)))
            self.assertEqual(block[-size:], raw)
            header = block[:-size]
            count = header[0] >> 4
            if count == 15:
                count += sum(header[1:])
            self.assertEqual(count, size)

    def test_properties_describe_the_profile(self):
        text = ramdisk.properties(props.PROFILES["s24"], "17/ABC/42:userdebug/dev-keys")
        values = props.parse(text)
        self.assertEqual(values["ro.product.model"], "SM-S921B")
        self.assertEqual(values["ro.build.fingerprint"],
                         "samsung/e1sxxx/e1s:17/ABC/42:userdebug/dev-keys")


if __name__ == "__main__":
    unittest.main()
