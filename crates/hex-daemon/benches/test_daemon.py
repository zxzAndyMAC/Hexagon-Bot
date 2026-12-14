import math
import unittest

from daemon import gates


class BenchLimits(unittest.TestCase):
    def test_each_launch_and_nearest_rank_are_strict(self):
        self.assertEqual(gates([99.9999], [0.9999]), (True, True))
        self.assertEqual(gates([100, 1], [1]), (False, False))
        self.assertEqual(gates([100.01], [1.001]), (False, False))
        self.assertEqual(gates([2], [0.9] * 99 + [50]), (True, True))
        self.assertEqual(gates([2], [0.9] * 98 + [1, 1.1]), (True, False))

    def test_missing_or_invalid_measurements_never_pass(self):
        for sample in ([], [math.nan], [math.inf], [-1]):
            self.assertEqual(gates(sample, sample), (False, False))


if __name__ == "__main__":
    unittest.main()
