#!/usr/bin/env python3
"""Exercise the login Keychain with a disposable Blob locker on macOS."""
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import secrets
import subprocess
import tempfile
import time
import tomllib

BINARY = Path(os.environ.get("BLOB_BINARY", "target/debug/blob")).resolve()
KEY = "projects/keyring/note"


def cli(home, *args, data=""):
    env = {k: v for k, v in os.environ.items() if not k.startswith("BLOB_")}
    env["BLOB_HOME"] = str(home)
    # Detach from the terminal so a passphrase prompt cannot mask a locked Keychain.
    result = subprocess.run([BINARY, *args, "--json"], env=env, input=data, text=True,
                            capture_output=True, start_new_session=True, timeout=30)
    if result.returncode:
        # The init response can contain a recovery phrase. Never log CLI output.
        raise RuntimeError(f"blob {args[0]} exited with status {result.returncode}")
    return json.loads(result.stdout)


def keychain(action, account):
    # Match both attributes of this new locker. Never ask security for the password.
    if not re.fullmatch(r"(?:admin:)?[0-9a-f]{32}", account):
        raise ValueError("Invalid test Keychain account")
    return subprocess.run(["/usr/bin/security", action + "-generic-password",
                           "-s", "blob.locker", "-a", account],
                          capture_output=True, timeout=15).returncode


def remove_entry(account):
    # security returns the low byte of errSecItemNotFound (-25300).
    missing = 44
    status = keychain("find", account)
    if status == missing:
        return
    if status or keychain("delete", account) or keychain("find", account) != missing:
        raise RuntimeError("Could not verify removal of the test Keychain entry")


def remove_key(home):
    # init can write the config and then fail while starting the daemon.
    config = home / "config.toml"
    if config.exists():
        settings = tomllib.loads(config.read_text())
        if settings["secret_mode"] == "keyring":
            remove_entry(settings["locker_id"])


def admin_account(home):
    account = (home / "admin.keyring").read_text()
    if not re.fullmatch(r"admin:[0-9a-f]{32}", account):
        raise ValueError("Invalid test admin account")
    return account


def remove_admin(home):
    if (home / "admin.keyring").exists():
        remove_entry(admin_account(home))


def stop(home):
    pid = home / "run/daemon.pid"
    if pid.exists():
        cli(home, "daemon", "stop")
        for _ in range(100):
            if not pid.exists():
                return
            time.sleep(0.05)
        raise RuntimeError("Test daemon did not stop")


def check_restart(home, locker_id, text):
    config = tomllib.loads((home / "config.toml").read_text())
    assert config["locker_id"] == locker_id and config["secret_mode"] == "keyring"
    assert not (home / "secret.key").exists()
    assert not (home / "admin.token").exists()
    assert keychain("find", locker_id) == 0
    assert keychain("find", admin_account(home)) == 0
    pid = home / "run/daemon.pid"
    previous = pid.read_text()
    stop(home)
    cli(home, "daemon", "start")
    assert pid.read_text() != previous
    assert cli(home, "get", KEY)["content"] == text
    stop(home)


def main():
    if platform.system() != "Darwin" or not __debug__:
        raise SystemExit("Run with macOS and Python assertions enabled")
    with BINARY.open("rb") as binary:
        digest = hashlib.file_digest(binary, "sha256").hexdigest()
    print(f"macOS {platform.mac_ver()[0]} {platform.machine()} | blob SHA-256 {digest}")
    # Keep Unix socket paths short even if the user's TMPDIR is long.
    with tempfile.TemporaryDirectory(prefix="blob-kc-", dir="/tmp") as directory, ExitStack() as cleanup:
        home, recovered = Path(directory) / "new", Path(directory) / "recovered"
        # Recovery reuses the master account but each home gets its own admin.
        cleanup.callback(remove_key, home)
        cleanup.callback(remove_admin, home)
        cleanup.callback(stop, home)
        result = cli(home, "init", "--yes")
        locker_id = result["locker_id"]
        text = "Keychain test " + secrets.token_hex(16)
        cli(home, "put", KEY, data=text)
        store = home / "store"
        assert not any(text.encode() in p.read_bytes() for p in store.rglob("*") if p.is_file())
        check_restart(home, locker_id, text)

        # Force recovery to recreate the key. Keep the phrase off disk and argv.
        remove_key(home)
        cleanup.callback(remove_admin, recovered)
        cleanup.callback(stop, recovered)
        restored = cli(recovered, "init", "--recover", "--yes", "--path", str(store),
                       "--phrase-file", "/dev/stdin", data=result["recovery_phrase"] + "\n")
        assert restored["recovered"] and restored["locker_id"] == locker_id
        check_restart(recovered, locker_id, text)
    print("PASS: macOS Keychain init, restart, phrase recovery, decryption and test key cleanup")


if __name__ == "__main__":
    main()
