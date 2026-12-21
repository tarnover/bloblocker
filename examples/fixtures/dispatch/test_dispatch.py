import unittest
from dispatch import batches, lookup


class BatchTests(unittest.TestCase):
    def test_full_batch(self):
        self.assertEqual(batches([1, 2, 3]), [[1, 2, 3]])

    def test_partial_batch(self):
        self.assertEqual(batches([1, 2, 3, 4, 5]), [[1, 2, 3], [4, 5]])

    def test_empty_queue(self):
        self.assertEqual(batches([]), [])

    def test_invalid_size(self):
        with self.assertRaises(ValueError):
            batches([1], 0)


class LookupTests(unittest.TestCase):
    def test_order(self):
        records = [{'id': 'a', 'value': 1}, {'id': 'b', 'value': 2}]
        self.assertEqual(lookup(records, ['b', 'a'])[0], [2, 1])

    def test_first_duplicate_wins(self):
        records = [{'id': 'a', 'value': 1}, {'id': 'a', 'value': 9}]
        self.assertEqual(lookup(records, ['a'])[0], [1])

    def test_missing_record(self):
        self.assertEqual(lookup([], ['missing'])[0], [None])


if __name__ == '__main__':
    unittest.main()
