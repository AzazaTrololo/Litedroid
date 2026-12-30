import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import metrics


class MetricsTest(unittest.TestCase):
    def test_cores_from_sums_processors_and_skips_total(self):
        before = {"stamp": 0, "run": {"Hv LP 0": 0, "Hv LP 1": 0, "_Total": 0}}
        after = {"stamp": 10_000_000, "run": {"Hv LP 0": 10_000_000, "Hv LP 1": 5_000_000, "_Total": 7_500_000}}
        self.assertAlmostEqual(metrics.cores_from(before, after), 1.5)

    def test_summarize_groups_and_takes_median(self):
        rows = [{"runner": "emu", "count": 1, "ram_mb": v, "leftovers": []} for v in (1, 100, 3)]
        self.assertEqual(metrics.summarize(rows), {("emu", 1): {"runs": 3, "ram_mb": 3}})


if __name__ == "__main__":
    unittest.main()
