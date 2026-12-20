"""Exercise cleanup without invoking Blob or the user's Keychain."""
from contextlib import redirect_stdout
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import keychain


class KeychainCleanup(unittest.TestCase):
    def exercise(self, interrupt=False):
        master = "a" * 32
        admins = ["admin:" + c * 32 for c in "bc"]
        unrelated = "admin:" + "d" * 32
        entries = {unrelated}

        def fake_cli(home, *args, **kwargs):
            if args[0] != "init":
                return {}
            recovering = "--recover" in args
            if recovering:
                self.assertNotIn(master, entries)
            account = admins[1 if recovering else 0]
            entries.update([master, account])
            (home / "store").mkdir(parents=True)
            (home / "config.toml").write_text(f'secret_mode = "keyring"\nlocker_id = "{master}"\n')
            (home / "admin.keyring").write_text(account)
            if recovering and interrupt:
                raise RuntimeError("Interrupted test recovery")
            return {"locker_id": master, "recovery_phrase": "fixture", "recovered": recovering}

        def fake_security(argv, **kwargs):
            self.assertEqual(argv[0], "/usr/bin/security")
            self.assertEqual(argv[2:5], ["-s", "blob.locker", "-a"])
            self.assertEqual(len(argv), 6)
            account = argv[5]
            if argv[1] == "delete-generic-password":
                entries.remove(account)
                return keychain.subprocess.CompletedProcess(argv, 0)
            self.assertEqual(argv[1], "find-generic-password")
            return keychain.subprocess.CompletedProcess(argv, 0 if account in entries else 44)

        with (patch.object(keychain.platform, "system", return_value="Darwin"),
              patch.object(keychain, "BINARY", Path(__file__)),
              patch.object(keychain, "cli", fake_cli),
              patch.object(keychain, "check_restart"),
              patch.object(keychain.subprocess, "run", fake_security),
              redirect_stdout(io.StringIO())):
            if interrupt:
                with self.assertRaisesRegex(RuntimeError, "Interrupted test recovery"):
                    keychain.main()
            else:
                keychain.main()
        self.assertEqual(entries, {unrelated})

    def test_both_admins_removed(self):
        self.exercise()

    def test_recovery_failure(self):
        self.exercise(interrupt=True)

    def test_invalid_admin_pointer(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(keychain, "keychain") as call:
            home = Path(directory)
            (home / "admin.keyring").write_text("a" * 32)
            with self.assertRaises(ValueError):
                keychain.remove_admin(home)
            call.assert_not_called()

    def test_entry_still_present_after_delete(self):
        with patch.object(keychain, "keychain", side_effect=[0, 0, 0]):
            with self.assertRaises(RuntimeError):
                keychain.remove_entry("admin:" + "a" * 32)


if __name__ == "__main__":
    unittest.main()
