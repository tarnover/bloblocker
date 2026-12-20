#!/usr/bin/env python3
"""Exercise parallel worktree handoffs and OpenCode registration in a disposable locker."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib

from e2e import BINARY, MCP


def main():
    # Canonical macOS TMPDIR paths can exceed the Unix socket path limit.
    with tempfile.TemporaryDirectory(prefix="blob-wt-", dir=None if os.name=="nt" else "/tmp") as directory:
        root = Path(directory).resolve()
        env = {**os.environ, "BLOB_HOME": str(root / "locker"), "BLOB_BINARY": BINARY}
        for key in ("BLOB_TOKEN", "BLOB_MASTER_SECRET", "BLOB_PASSPHRASE"):
            env.pop(key, None)
        clients = []

        def cli(*args, code=0, custom_env=None):
            result = subprocess.run([BINARY, *args, "--json"], cwd=root, env=custom_env or env,
                                    text=True, capture_output=True, timeout=40)
            assert result.returncode == code, (args[:2], result.returncode, result.stderr)
            return json.loads(result.stdout)

        def git(cwd, *args):
            result = subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                                     "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args],
                                    cwd=cwd, text=True, capture_output=True, timeout=15)
            assert result.returncode == 0, result.stderr
            return result.stdout.strip()

        try:
            cli("init", "--yes", "--insecure-file-key")
            repo = root / "main"
            repo.mkdir()
            git(repo, "init", "-b", "main")
            git(repo, "commit", "--allow-empty", "-m", "Initial")
            git(repo, "remote", "add", "origin", "https://fixture:secret@example.invalid/team/app.git?token=secret")
            worktrees = [root / name for name in ("auth", "api", "tests")]
            for name, path in zip(("auth", "api", "tests"), worktrees):
                git(repo, "worktree", "add", "-b", f"feature/{name}", str(path))
                git(path, "commit", "--allow-empty", "-m", name)

            for name in ("claude-code", "codex"):
                config = root / (name + (".toml" if name == "codex" else ".json"))
                cli("connect", name, "--config-file", str(config))
                parsed = tomllib.loads(config.read_text()) if name == "codex" else json.loads(config.read_text())
                server = parsed["mcp_servers" if name == "codex" else "mcpServers"]["blob"]
                assert server["env"]["BLOB_HOME"] == str(root / "locker")
                client_env = {**env, "GIT_DIR": str(repo / ".git"), "GIT_WORK_TREE": str(repo)}
                clients.append(MCP(client_env, worktrees[len(clients)], server["env"]["BLOB_TOKEN"]))

            config = root / "opencode.jsonc"
            original = '{\n // Preserve my settings\n "model": "fixture/model",\n "mcp": {},\n}\n'
            config.write_text(original)
            connected = cli("connect", "opencode", "--config-file", str(config), "--opencode-format", "v1",
                            "--skill", "--skill-dir", str(root / "skills"),
                            custom_env={**env, "BLOB_HOME": "locker"})
            assert Path(connected["backup"]).read_text() == original
            assert "// Preserve my settings" in config.read_text()
            if os.name == "nt":
                subprocess.run(["powershell.exe", "-NoProfile", "-Command",
                    "$acl=[IO.File]::GetAccessControl($env:TEST_CONFIG); "
                    "$sid=[Security.Principal.WindowsIdentity]::GetCurrent().User; "
                    "if (!$acl.AreAccessRulesProtected -or $acl.Access.Count -ne 1 -or "
                    "$acl.Access[0].IdentityReference.Translate([Security.Principal.SecurityIdentifier]) -ne $sid) {exit 1}"],
                    env={**env, "TEST_CONFIG": str(config)}, check=True)
            else:
                assert (config.stat().st_mode & 0o777) == 0o600
            assert Path(connected["skill"]["path"]).read_bytes() == (Path(__file__).resolve().parent.parent / "skills/blob/SKILL.md").read_bytes()
            before = config.read_bytes()
            repeated = cli("connect", "opencode", "--config-file", str(config))
            assert repeated["changed"] is False and config.read_bytes() == before
            # Retrieve a JSON rendering using a separate V1 config with the same cached token.
            plain = root / "opencode-plain.json"
            cli("connect", "opencode", "--config-file", str(plain), "--opencode-format", "v1")
            server = json.loads(plain.read_text())["mcp"]["blob"]
            assert server["command"] == [BINARY, "mcp"] and server["cwd"] == "."
            assert server["environment"]["BLOB_HOME"] == str(root / "locker")
            clients.append(MCP(env, worktrees[2], server["environment"]["BLOB_TOKEN"]))

            v2 = root / "opencode-v2.json"
            cli("connect", "opencode", "--config-file", str(v2), "--opencode-format", "v2")
            v2server = json.loads(v2.read_text())["mcp"]["servers"]["blob"]
            assert v2server["pool"] is False and v2server["protocol"] == "legacy"
            assert v2server["command"] == server["command"]
            assert v2server["environment"] == server["environment"]
            token_file = root / "locker/connections/opencode.json"
            token_before = token_file.read_bytes()
            bad = root / "malformed.jsonc"
            bad.write_text('{"mcp": []}')
            cli("connect", "opencode", "--config-file", str(bad), "--scope", "checkpoints:r", code=2)
            assert bad.read_text() == '{"mcp": []}' and token_file.read_bytes() == token_before

            global_env = {**env, "XDG_CONFIG_HOME": str(root / "xdg")}
            global_env.pop("OPENCODE_CONFIG", None)
            global_config = root / "xdg/opencode/opencode.jsonc"
            global_config.parent.mkdir(parents=True)
            global_config.write_text("// Personal configuration\n")
            installed = cli("connect", "opencode", "--opencode-format", "v2", "--skill", custom_env=global_env)
            assert Path(installed["path"]) == global_config
            assert Path(installed["skill"]["path"]) == root / "xdg/opencode/skills/blob/SKILL.md"
            repeated = cli("connect", "opencode", "--skill", custom_env=global_env)
            assert not repeated["changed"] and not repeated["skill"]["changed"]

            def checkpoint(index):
                return clients[index].tool("blob_checkpoint", {
                    "task": f"task-{index}", "status": "in_progress", "summary": "Worktree fixture",
                    "next_action": "Review this branch", "if_version": 0,
                    "context": {"session": f"worker-{index}"},
                })
            with ThreadPoolExecutor(max_workers=3) as pool:
                list(pool.map(checkpoint, range(3)))
            for index, path in enumerate(worktrees):
                loaded = clients[(index + 1) % 3].tool("blob_resume", {"task": f"task-{index}"})
                context = loaded["checkpoint"]["context"]
                assert context["repo"] == "https://example.invalid/team/app.git"
                assert context["branch"] == git(path, "branch", "--show-current")
                assert context["commit"] == git(path, "rev-parse", "HEAD")
                assert Path(context["worktree"]).samefile(path) and Path(context["cwd"]).samefile(path)
                assert context["session"] == f"worker-{index}"

            # Reusing a loaded checkpoint must refresh its commit without restarting MCP.
            saved = clients[0].tool("blob_resume", {"task": "task-0"})
            git(worktrees[0], "commit", "--allow-empty", "-m", "Next change")
            params = {k: saved["checkpoint"][k] for k in ("task", "status", "summary", "next_action", "context")}
            params["if_version"] = saved["version"]
            clients[0].tool("blob_checkpoint", params)
            current = clients[1].tool("blob_resume", {"task": "task-0"})
            assert current["checkpoint"]["context"]["commit"] == git(worktrees[0], "rev-parse", "HEAD")
            assert current["checkpoint"]["context"]["commit"] != saved["checkpoint"]["context"]["commit"]

            # Two different worktrees race on the same task: one wins, one conflicts.
            def compete(index):
                args = {"task": "task-0", "status": "in_progress", "summary": "Concurrent handoff",
                        "next_action": "Continue", "if_version": current["version"]}
                return clients[index].call("tools/call", {"name": "blob_checkpoint", "arguments": args})["result"]
            with ThreadPoolExecutor(max_workers=2) as pool:
                results = list(pool.map(compete, (1, 2)))
            failures = [r for r in results if r.get("isError")]
            assert len(failures) == 1 and failures[0]["structuredContent"]["error"]["code"] == "conflict"
            clients[0].tool("blob_checkpoint", {**params, "context": {"cwd": str(root)}, "if_version": 3}, error="forbidden")
            manual = {"task": "manual", "status": "in_progress", "summary": "Remote task", "next_action": "Continue",
                      "auto_context": False, "context": {"repo": "remote", "cwd": "/other/machine", "commit": "explicit"}}
            clients[0].tool("blob_checkpoint", manual)
            assert clients[1].tool("blob_resume", {"task": "manual"})["checkpoint"]["context"] == manual["context"]

            # Optional real vendor check: no models, private config, or user registration touched.
            vendor = os.environ.get("BLOB_OPENCODE_BINARY")
            if vendor:
                detected = root / "opencode-detected.json"
                cli("connect", "opencode", "--config-file", str(detected),
                    custom_env={**env, "PATH": str(Path(vendor).parent) + os.pathsep + env["PATH"]})
                assert json.loads(detected.read_text())["mcp"]["blob"]["enabled"] is True
                isolated = {**env, "OPENCODE_CONFIG": str(plain), "OPENCODE_CONFIG_DIR": str(root / "opencode"),
                            "XDG_CONFIG_HOME": str(root / "config"), "XDG_DATA_HOME": str(root / "data"),
                            "XDG_CACHE_HOME": str(root / "cache"), "XDG_STATE_HOME": str(root / "state")}
                result = subprocess.run([vendor, "--pure", "mcp", "list"], cwd=worktrees[2], env=isolated,
                                        capture_output=True, text=True, timeout=60)
                assert result.returncode == 0 and "blob" in result.stdout and "connected" in result.stdout.lower(), "OpenCode did not connect"
                print("PASS: installed OpenCode connects to the generated V1 registration")
            print("PASS: three worktrees share one locker; Git context refresh, cross-agent resume, conflict handling, manual context and V1/V2 registration")
        finally:
            for client in clients:
                client.close()
            subprocess.run([BINARY, "daemon", "stop", "--json"], env=env, capture_output=True, timeout=10)


if __name__ == "__main__":
    main()
