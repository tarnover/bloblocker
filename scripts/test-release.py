#!/usr/bin/env python3
"""Exercise release installation over local TLS and publication without live writes."""
import contextlib
import hashlib
import http.server
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import sys
import tempfile
import threading
import tomllib
import unittest
import urllib.error
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
ARCHIVE = "blob-x86_64-unknown-linux-gnu.tar.gz"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]

class InstallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not (ROOT / "dist" / ARCHIVE).exists():
            raise unittest.SkipTest("Build/package the Linux x86_64 archive first")
        cls.temp = tempfile.TemporaryDirectory(prefix="blob-release-test-")
        cls.root = Path(cls.temp.name)
        release = cls.root / "v0.1.0-rc.1"
        release.mkdir()
        cls.archive = release / ARCHIVE
        cls.sidecar = release / (ARCHIVE + ".sha256")
        shutil.copyfile(ROOT / "dist" / ARCHIVE, cls.archive)
        cls.checksum = hashlib.sha256(cls.archive.read_bytes()).hexdigest() + "  " + ARCHIVE + "\n"
        cert, key = cls.root / "cert.pem", cls.root / "key.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                        "-keyout", str(key), "-out", str(cert), "-subj", "/CN=localhost",
                        "-addext", "subjectAltName=IP:127.0.0.1"], check=True, capture_output=True)
        cls.headers = []
        class Handler(http.server.SimpleHTTPRequestHandler):
            def __init__(self, *args, **kwargs):
                super().__init__(*args, directory=str(cls.root), **kwargs)
            def do_GET(self):
                cls.headers.append(self.headers.get("Authorization"))
                super().do_GET()
            def log_message(self, *args):
                pass
        cls.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, key)
        cls.server.socket = context.wrap_socket(cls.server.socket, server_side=True)
        cls.worker = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.worker.start()
        cls.env = {**os.environ, "CURL_CA_BUNDLE": str(cert),
                   "BLOB_RELEASE_BASE_URL": "https://127.0.0.1:" + str(cls.server.server_port),
                   "BLOB_RELEASE_TOKEN": "disposable-test-token"}

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.worker.join()
        cls.temp.cleanup()

    def setUp(self):
        self.sidecar.write_text(self.checksum)
        self.prefix = self.root / self._testMethodName

    def install(self, online=False):
        script = ROOT / "scripts" / ("install-release.sh" if online else "install.sh")
        source = "v0.1.0-rc.1" if online else str(self.archive)
        return subprocess.run(["sh", str(script), source, str(self.prefix)], env=self.env,
                              capture_output=True, text=True, timeout=30)

    def test_offline_install(self):
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"blob {VERSION}", result.stdout)
        self.assertTrue((self.prefix / "bin/blob").is_file())

    def test_https_private_install(self):
        self.headers.clear()
        result = self.install(online=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.headers, ["token disposable-test-token"] * 2)

    def test_wrong_checksum_preserves_existing_binary(self):
        binary = self.prefix / "bin/blob"
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b"existing-installation")
        self.sidecar.write_text("0" * 64 + "  " + ARCHIVE + "\n")
        for online in (False, True):
            result = self.install(online)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Checksum mismatch", result.stderr)
            self.assertEqual(binary.read_bytes(), b"existing-installation")

    def test_missing_checksum(self):
        self.sidecar.unlink()
        self.assertNotEqual(self.install().returncode, 0)
        self.assertNotEqual(self.install(True).returncode, 0)
        self.assertFalse(self.prefix.exists())

    def test_upgrade_preserves_running_executable(self):
        for online in (False, True):
            with self.subTest(online=online):
                binary = self.prefix / "bin/blob"
                self.assertEqual(self.install(online).returncode, 0)
                env = {k: v for k, v in self.env.items() if not k.startswith("BLOB_")}
                env.update(BLOB_HOME=str(self.root / ("active-" + str(online))), BLOB_BINARY=str(binary))
                initialized = subprocess.run([str(binary), "init", "--yes", "--insecure-file-key", "--json"],
                                             env=env, capture_output=True, text=True, timeout=30)
                try:
                    self.assertEqual(initialized.returncode, 0, initialized.stderr)
                    result = self.install(online)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    status = subprocess.run([str(binary), "daemon", "status", "--json"],
                                            env=env, capture_output=True, text=True, check=True, timeout=10)
                    self.assertEqual(json.loads(status.stdout)["daemon"], "running")
                    version = subprocess.run([str(binary), "--version"], capture_output=True, text=True, check=True)
                    self.assertIn(f"blob {VERSION}", version.stdout)
                    self.assertFalse(list(binary.parent.glob(".blob-install.*")))
                finally:
                    subprocess.run([str(binary), "daemon", "stop", "--json"], env=env,
                                   capture_output=True, timeout=10)

    def test_failed_copy_preserves_existing_binary(self):
        binary = self.prefix / "bin/blob"
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b"existing-installation")
        commands = self.root / "failing-copy"
        commands.mkdir(exist_ok=True)
        installer = commands / "install"
        installer.write_text('#!/bin/sh\nfor destination do :; done\nprintf partial > "$destination"\nexit 1\n')
        installer.chmod(0o755)
        with patch.dict(self.env, {"PATH": str(commands) + os.pathsep + self.env["PATH"]}):
            for online in (False, True):
                with self.subTest(online=online):
                    binary.write_bytes(b"existing-installation")
                    result = self.install(online)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual(binary.read_bytes(), b"existing-installation")
                    self.assertFalse(list(binary.parent.glob(".blob-install.*")))

class PublicationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="blob-publish-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        dist = self.root / "dist"
        dist.mkdir()
        (dist / ARCHIVE).write_bytes(b"test archive fixture")
        self.digest = hashlib.sha256(b"test archive fixture").hexdigest()
        self.sidecar = dist / (ARCHIVE + ".sha256")
        self.sidecar.write_text(self.digest + "  " + ARCHIVE + "\n")
        notes = self.root / "notes.md"
        notes.write_text("Disposable candidate")
        self.args = ["publish-release.py", "v0.1.0-rc.1", "--notes", str(notes), "--dist", str(dist)]
        spec = importlib.util.spec_from_file_location("publish_release", ROOT / "scripts/publish-release.py")
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        self.requests = []
        self.existing = False
        self.fail_upload = False
        self.dirty = False

    def git(self, args, **kwargs):
        if args[1] == "remote":
            return "ssh://git@release.invalid:2222/owner/repo.git\n"
        if args[1] == "rev-parse":
            return "a" * 40 + "\n"
        if args[1] == "status":
            return " M source.rs\n" if self.dirty else ""
        raise AssertionError(args)

    def open(self, req, **kwargs):
        self.requests.append(req)
        self.assertTrue(req.full_url.startswith("https://release.invalid/api/v1/repos/owner/repo/"))
        self.assertEqual(req.headers["Authorization"], "token fixture-token")
        if "/releases/tags/" in req.full_url and not self.existing:
            raise urllib.error.HTTPError(req.full_url, 404, "not found", {}, None)
        if "/assets?" in req.full_url and self.fail_upload:
            raise urllib.error.HTTPError(req.full_url, 500, "upload failed", {}, None)
        return io.BytesIO(json.dumps({"id": 42, "html_url": "https://release.invalid/owner/repo/releases/42"}).encode())

    def run_publish(self, *flags):
        with patch.object(sys, "argv", self.args + list(flags)), patch.object(self.module.subprocess, "check_output", self.git), \
             patch.object(self.module.urllib.request, "build_opener", return_value=self), \
             patch.dict(os.environ, {"FORGEJO_TOKEN": "fixture-token"}), \
             contextlib.redirect_stdout(io.StringIO()) as output, contextlib.redirect_stderr(io.StringIO()):
            self.module.main()
            return output.getvalue()

    def test_dry_run_only_emits_manifest(self):
        output = json.loads(self.run_publish("--dry-run"))
        self.assertEqual(output["artifacts"][ARCHIVE], self.digest)
        self.assertEqual(self.requests, [])

    def test_draft_and_publish_order(self):
        self.run_publish("--publish")
        self.assertEqual([r.method for r in self.requests], ["GET", "POST", "POST", "POST", "POST", "PATCH"])
        created = json.loads(self.requests[1].data)
        self.assertTrue(created["draft"])
        self.assertEqual(created["target_commitish"], "a" * 40)
        self.assertEqual(json.loads(self.requests[-1].data), {"draft": False})

    def test_existing_release_refuses_overwrite(self):
        self.existing = True
        with self.assertRaises(SystemExit):
            self.run_publish("--publish")
        self.assertEqual([r.method for r in self.requests], ["GET"])

    def test_upload_failure_keeps_draft(self):
        self.fail_upload = True
        with self.assertRaises(urllib.error.HTTPError) as raised:
            self.run_publish("--publish")
        raised.exception.close()
        self.assertNotIn("PATCH", [r.method for r in self.requests])

    def test_dirty_source_refuses_release(self):
        self.dirty = True
        with self.assertRaises(SystemExit):
            self.run_publish()
        self.assertEqual(self.requests, [])

    def test_bad_checksum_refuses_release(self):
        self.sidecar.write_text("0" * 64 + "  " + ARCHIVE)
        with self.assertRaises(SystemExit):
            self.run_publish()
        self.assertEqual(self.requests, [])

    def test_checksum_manifest_is_uploaded_to_draft(self):
        (self.root / "dist/SHA256SUMS").write_text(self.digest + "  " + ARCHIVE + "\n")
        self.run_publish()
        self.assertTrue(self.requests[-1].full_url.endswith("name=SHA256SUMS"))
        self.assertNotIn("PATCH", [r.method for r in self.requests])

    def test_stale_manifest_refuses_release(self):
        (self.root / "dist/SHA256SUMS").write_text("0" * 64 + "  " + ARCHIVE + "\n")
        with self.assertRaises(SystemExit):
            self.run_publish()
        self.assertEqual(self.requests, [])

if __name__ == "__main__":
    os.chdir(ROOT)
    unittest.main()
