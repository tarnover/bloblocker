"""macOS socket and LaunchAgent checks using isolated homes, without loading jobs."""
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import time
import unittest

BINARY = Path(os.environ.get("BLOB_BINARY", "target/debug/blob")).resolve()


@unittest.skipUnless(sys.platform == "darwin", "macOS startup checks")
class MacStartup(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir="/private/tmp", prefix="bl-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.env = {"HOME": temp.name, "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"}

    def cli(self, env, *args, code=0):
        result = subprocess.run([BINARY, *args, "--json"], cwd=self.root, env=env,
                                capture_output=True, timeout=30)
        self.assertEqual(result.returncode, code, args)
        return json.loads(result.stdout)

    def stop(self, env, home):
        pid = home / "run/daemon.pid"
        if pid.exists():
            self.cli(env, "daemon", "stop")
            for _ in range(200):
                if not pid.exists():
                    return
                time.sleep(0.025)
            self.fail("Test daemon failed to stop")

    def init(self, env, home, *args):
        self.addCleanup(self.stop, env, home)
        result = self.cli(env, "init", "--yes", "--insecure-file-key", *args)
        self.assertTrue(result["initialized"])
        self.stop(env, home)

    def test_socket_limit_counts_bytes_before_writing(self):
        for prefix in ("a", "東京"):
            for length in (100, 103, 104, 120):
                with self.subTest(prefix=prefix, length=length):
                    suffix = "run/lockerd.sock"
                    pad = length - len(bytes(self.root / prefix / suffix))
                    home = self.root / (prefix + "x" * pad)
                    self.assertEqual(len(bytes(home / suffix)), length)
                    env = dict(self.env, BLOB_HOME=str(home))
                    if length > 103:
                        store = self.root / f"store-{prefix}-{length}"
                        for _ in range(2):
                            result = self.cli(env, "init", "--yes", "--insecure-file-key",
                                              "--path", store, code=2)
                            self.assertEqual(result["error"]["code"], "invalid_argument")
                            self.assertIn(f"{length} bytes", result["error"]["message"])
                            self.assertNotIn("recovery_phrase", result)
                            self.assertFalse(home.exists())
                            self.assertFalse(store.exists())
                        home = self.root / f"short-{prefix}-{length}"
                        env["BLOB_HOME"] = str(home)
                        self.init(env, home, "--path", store)
                    else:
                        self.init(env, home)
                    self.cli(env, "daemon", "start")
                    self.assertTrue(self.cli(env, "doctor", "--backend-probe")["ok"])
                    self.stop(env, home)

    def test_runtime_directory_is_checked_when_selected(self):
        env = dict(self.env, XDG_RUNTIME_DIR=str(self.root / ("r" * 110)))
        self.cli(env, "init", "--yes", "--insecure-file-key", code=2)
        self.assertFalse((self.root / ".blob").exists())
        home = self.root / "custom"
        self.init(dict(env, BLOB_HOME=str(home)), home)

    def test_late_start_failure_keeps_the_locker_recoverable(self):
        home = self.root / "locker"
        env = dict(self.env, BLOB_HOME=str(home))
        home.mkdir()
        blocked = home / "run"
        blocked.write_text("fixture")
        self.addCleanup(self.stop, env, home)
        result = self.cli(env, "init", "--yes", "--insecure-file-key", code=1)
        self.assertNotIn("recovery_phrase", result)
        self.assertIn("blob daemon start", result["error"]["hint"])
        self.assertIn("blob phrase show", result["error"]["hint"])
        blocked.unlink()
        self.cli(env, "daemon", "start")
        self.assertTrue(self.cli(env, "doctor", "--backend-probe")["ok"])

    def test_jobs_start_only_their_own_locker(self):
        jobs = {}
        for name in (".blob", "test one", "café & <東京>"):
            home = self.root / name
            env = self.env if name == ".blob" else dict(self.env, BLOB_HOME=name)
            self.init(env, home)
            install = dict(env, BLOB_TOKEN="sentinel", BLOB_PASSPHRASE="sentinel")
            path = Path(self.cli(install, "daemon", "install")["installed"])
            self.assertEqual(path.parent, self.root / "Library/LaunchAgents")
            job = plistlib.loads(path.read_bytes())
            self.assertEqual(path.name, job["Label"] + ".plist")
            self.assertTrue(job["RunAtLoad"])
            self.assertEqual(job["ProgramArguments"], [str(BINARY), "daemon", "run"])
            self.assertNotIn(b"sentinel", path.read_bytes())
            if name == ".blob":
                self.assertEqual(job["Label"], "com.blob.locker")
                self.assertNotIn("EnvironmentVariables", job)
            else:
                self.assertEqual(job["EnvironmentVariables"], {"BLOB_HOME": str(home)})
            inode = path.stat().st_ino
            again = self.cli(dict(self.env, BLOB_HOME=str(home)), "daemon", "install")
            self.assertEqual(again["installed"], str(path))
            self.assertIsNone(again["backup"])
            self.assertEqual(path.stat().st_ino, inode)
            if name == "test one":
                path.write_bytes(b"old job")
                updated = self.cli(env, "daemon", "install")
                self.assertEqual(Path(updated["backup"]).read_bytes(), b"old job")
                self.assertEqual(plistlib.loads(path.read_bytes()), job)
            jobs[home] = job
        self.assertEqual(len({j["Label"] for j in jobs.values()}), 3)

        # Use the actual job arguments and environment from a different cwd.
        # No user launchd domain or login session is modified.
        for home, job in jobs.items():
            env = {**self.env, **job.get("EnvironmentVariables", {})}
            with subprocess.Popen(job["ProgramArguments"], cwd="/", env=env) as child:
                try:
                    pid = home / "run/daemon.pid"
                    for _ in range(200):
                        if pid.exists() or child.poll() is not None:
                            break
                        time.sleep(0.025)
                    self.assertEqual(int(pid.read_text()), child.pid)
                    self.assertTrue(self.cli(env, "doctor", "--backend-probe")["ok"])
                    self.stop(env, home)
                    self.assertEqual(child.wait(timeout=5), 0)
                finally:
                    if child.poll() is None:
                        child.terminate()


if __name__ == "__main__":
    unittest.main()
