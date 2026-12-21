"""Check the live exercise setup without starting a daemon or calling a model."""
import tempfile
from pathlib import Path
import unittest

from demos import prepare, git, tests


class PreparedExercises(unittest.TestCase):
    def test_worktrees_remain_clean_and_mergeable(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / 'exercise'
            prepare(root, 'worktrees')
            for name in ('app', 'candidate-a', 'candidate-b'):
                self.assertEqual(git(root / name, 'status', '--porcelain'), '')
                self.assertTrue((root / name / 'DEMO.md').is_file())
            self.assertFalse(tests(root / 'candidate-a')[0])
            self.assertTrue(tests(root / 'candidate-b')[0])
            git(root / 'app', 'merge', '--ff-only', 'candidate-b')
            self.assertTrue(tests(root / 'app')[0])

    def test_existing_directory_is_preserved(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            sentinel = root / 'keep.txt'
            sentinel.write_text('keep')
            with self.assertRaisesRegex(RuntimeError, 'new directory'):
                prepare(root, 'handoff')
            self.assertEqual(list(root.iterdir()), [sentinel])
            self.assertEqual(sentinel.read_text(), 'keep')


if __name__ == '__main__':
    unittest.main()
