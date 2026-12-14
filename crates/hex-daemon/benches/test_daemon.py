from contextlib import redirect_stdout
import io
import math
import unittest

from daemon import gates


class BenchLimits(unittest.TestCase):
    def test_each_launch_and_nearest_rank_are_strict(self):
        self.assertEqual(gates([99.9999], [0.9999], [15]), (True, True, True))
        self.assertEqual(gates([100, 1], [1], [15]), (False, False, True))
        self.assertEqual(gates([100.01], [1.001], [15]), (False, False, True))
        self.assertEqual(gates([2], [0.9] * 99 + [50], [15]), (True, True, True))
        self.assertEqual(gates([2], [0.9] * 98 + [1, 1.1], [15]), (True, False, True))

    def test_missing_or_invalid_measurements_never_pass(self):
        for sample in ([], [math.nan], [math.inf], [-1]):
            self.assertEqual(gates(sample, sample, [15]), (False, False, True))

    def test_all_rss_samples_must_be_in_the_closed_interval(self):
        self.assertEqual(gates([99], [.99], [10, 25]), (True, True, True))
        for samples in ([], [9.9999, 12], [12, 25.0001], [math.nan], [math.inf]):
            self.assertEqual(gates([99], [.99], samples), (True, True, False))

    def test_rss_parse_and_missing_samples(self):
        from daemon import rss_mb, run
        self.assertEqual(rss_mb(b"  15625\n"), 16)
        for bad in (b"", b"  ", b"12 45", b"-1", b"not-a-number"):
            with self.assertRaises(ValueError):
                rss_mb(bad)
        with redirect_stdout(io.StringIO()) as output:
            self.assertFalse(run("unused", samples=0))
        self.assertIn("missing_measurements FAIL", output.getvalue())


if __name__ == "__main__":
    unittest.main()
