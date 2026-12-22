"""Check the live exercise setup without starting a daemon or calling a model."""
import tempfile
from pathlib import Path
import unittest

from demos import ROOT, prepare, setup, git, replay, tests


class PreparedExercises(unittest.TestCase):
    def test_webhook_handoff_reproduces_and_recovers_the_recorded_incident(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / 'exercise'
            prepare(root, 'handoff')
            app = root / 'app'
            self.assertEqual(git(app, 'status', '--porcelain'), '')
            self.assertFalse((root / 'locker').exists())
            self.assertFalse((app / 'solutions').exists())
            self.assertRegex((app / 'DEMO.md').read_text(), r'webhook-recovery-[0-9a-f]{8}')
            ok, output = tests(app, expected=16)
            self.assertFalse(ok)
            self.assertIn('failures=2', output)
            before, _ = replay(app)
            self.assertEqual((before['received_unique'], before['missing'], before['duplicates']),
                             (808, 1592, 24))
            control, _ = replay(app, '--no-faults', '--no-restart')
            self.assertEqual(control['missing'], 1600)
            solution = str(ROOT / 'solutions' / 'relay.patch')
            git(app, 'apply', '--ignore-space-change', '--include=test_relay.py', solution)
            ok, output = tests(app, expected=21)
            self.assertFalse(ok)
            self.assertIn('failures=7', output)
            git(app, 'apply', '--ignore-space-change', '--exclude=test_relay.py', solution)
            self.assertTrue(tests(app, expected=21)[0])
            after, _ = replay(app)
            self.assertEqual((after['received_unique'], after['missing'], after['duplicates']),
                             (2400, 0, 0))
            self.assertEqual(after['per_tenant'], {'north': 800, 'south': 800, 'west': 800})
            self.assertEqual(after['worker_restarts'], 1)
            self.assertGreater(after['endpoint_outcomes']['503'], 0)
            self.assertGreater(after['endpoint_outcomes']['accepted_then_timeout'], 0)

    def test_solution_accepts_windows_line_endings(self):
        with tempfile.TemporaryDirectory() as folder:
            app = setup(Path(folder), 'handoff')
            for path in app.glob('*.py'):
                path.write_bytes(path.read_text(encoding='utf-8').replace('\n', '\r\n').encode('utf-8'))
            patch = Path(folder) / 'solution.patch'
            source = (ROOT / 'solutions' / 'relay.patch').read_text(encoding='utf-8')
            for ending in ('\n', '\r\n'):
                with self.subTest(patch_line_ending=repr(ending)):
                    patch.write_bytes(source.replace('\n', ending).encode('utf-8'))
                    git(app, 'apply', '--check', '--ignore-space-change', str(patch))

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
