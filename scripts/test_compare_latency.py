import unittest

from compare_latency import compare, parse


class CompareLatency(unittest.TestCase):
    def test_missing_or_duplicate_fails_closed(self):
        row = "latency enter (us, n=200) p50=1.00 p95=2.00 p99=3.00"
        with self.assertRaises(ValueError):
            parse(row)
        both = row + "\n" + row.replace("enter", "typing_4_keys")
        self.assertEqual(parse(both)["enter"], (1, 2, 3))
        with self.assertRaises(ValueError):
            parse(both + "\n" + row)

    def test_isolated_spike_and_small_deltas_are_tolerated(self):
        normal = {"enter": (10, 20, 30), "typing_4_keys": (1, 2, 3)}
        jitter = dict(normal, enter=(35, 60, 95))
        spike = dict(normal, enter=(35, 60, 3000))
        self.assertFalse(compare([normal]*3, [normal, jitter, spike])[0])
        self.assertTrue(compare([normal]*3, [normal, spike, spike])[0])
        self.assertFalse(compare([spike]*3, [normal]*3)[0])


if __name__ == "__main__":
    unittest.main()
