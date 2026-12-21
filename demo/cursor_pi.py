#!/usr/bin/env python3
"""Cursor/Pi connector checks; add --pi-runtime PATH for the installed Pi client."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from e2e import BINARY, MCP


def main(pi_runtime):
    source = Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix="blob-clients-", dir=None if os.name == "nt" else "/tmp") as temp:
        root = Path(temp).resolve()
        env = {**os.environ, "BLOB_HOME": str(root / "locker"),
               "PI_CODING_AGENT_DIR": str(root / "pi agent"), "HOME": str(root / "user")}
        for key in ("BLOB_TOKEN", "BLOB_MASTER_SECRET", "BLOB_PASSPHRASE"):
            env.pop(key, None)
        clients = []

        def cli(*args, code=0, custom_env=None):
            result = subprocess.run([BINARY, *args, "--json"], cwd=root, env=custom_env or env,
                                    text=True, capture_output=True, timeout=40)
            assert result.returncode == code, (args[:2], result.returncode, result.stderr)
            return json.loads(result.stdout)

        try:
            cli("init", "--yes", "--insecure-file-key")
            configs = {"cursor": root / "cursor/mcp.json", "pi": root / "pi agent/mcp.json"}
            servers = {}
            for name, config in configs.items():
                config.parent.mkdir(parents=True)
                original = '{"mcpServers":{"existing":{"command":"unused","enabled":false}}}'
                config.write_text(original)
                args = ["connect", name, "--skill"]
                if name == "cursor":
                    args += ["--config-file", str(config), "--skill-dir", str(config.parent / "skills")]
                connected = cli(*args)
                assert connected["configured"] and connected["skill"]["installed"]
                assert Path(connected["path"]) == config
                assert Path(connected["backup"]).read_text() == original
                parsed = json.loads(config.read_text())
                assert parsed["mcpServers"]["existing"] == json.loads(original)["mcpServers"]["existing"]
                servers[name] = server = parsed["mcpServers"]["blob"]
                assert server["command"] == BINARY and server["args"] == ["mcp"]
                assert server["env"]["BLOB_HOME"] == env["BLOB_HOME"]
                assert all(isinstance(v, str) for v in server["env"].values())
                skill = config.parent / "skills/blob/SKILL.md"
                bundled = (source / "skills/blob/SKILL.md").read_bytes()
                assert Path(connected["skill"]["path"]) == skill and skill.read_bytes() == bundled
                repeated = cli(*args)
                assert not repeated["changed"] and not repeated["skill"]["changed"]
                skill.write_text("Custom handoff instructions")
                changed = cli(*args)
                assert Path(changed["skill"]["backup"]).read_text() == "Custom handoff instructions"
                assert skill.read_bytes() == bundled
                before = config.read_bytes()
                cli("connect", name, "--config-file", str(config), "--skill", code=2)
                assert config.read_bytes() == before
                config.write_text("{broken")
                cli(*args, code=2)
                assert config.read_text() == "{broken"
                config.write_bytes(before)
                if os.name != "nt":
                    for private in (config, skill, Path(connected["backup"]), Path(changed["skill"]["backup"])):
                        assert private.stat().st_mode & 0o777 == 0o600

            if os.name != "nt":
                default = cli("connect", "cursor", "--skill")
                assert Path(default["path"]) == root / "user/.cursor/mcp.json"
                assert Path(default["skill"]["path"]) == root / "user/.cursor/skills/blob/SKILL.md"
                default = cli("connect", "pi", "--skill", custom_env={**env, "PI_CODING_AGENT_DIR": "~/pi profile"})
                assert Path(default["path"]) == root / "user/pi profile/mcp.json"
                assert Path(default["skill"]["path"]) == root / "user/pi profile/skills/blob/SKILL.md"

            cursor = MCP(env, root, servers["cursor"]["env"]["BLOB_TOKEN"])
            clients.append(cursor)
            assert len(cursor.call("tools/list", {})["result"]["tools"]) == 5
            saved = cursor.tool("blob_put", {"namespace": "getting-started", "name": "cursor.txt",
                                             "content": "Hello from Cursor", "if_version": 0})
            cursor.tool("blob_checkpoint", {"task": "cursor-to-pi", "status": "in_progress",
                "summary": "Cursor handoff", "next_action": "Read in Pi", "auto_context": False,
                "if_version": 0, "artifacts": [{"uri": saved["uri"], "description": "Cursor note"}]})
            if pi_runtime:
                runtime = Path(pi_runtime).resolve()
                command = ["node", str(runtime / "node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js")]
                listed = subprocess.run([*command, "mcp", "list"], cwd=root, env=env,
                                        text=True, capture_output=True, timeout=45)
                assert listed.returncode == 0, "Pi MCP connection failed: " + listed.stderr
                assert "blob" in listed.stdout and "5 tools" in listed.stdout, listed.stdout
                result = subprocess.run(["node", str(source / "demo/pi-client.mjs"), str(runtime), str(configs["pi"])],
                                        cwd=root, env=env, text=True, capture_output=True, timeout=60)
                assert result.returncode == 0, result.stderr
                print(result.stdout.strip())
            else:
                pi = MCP(env, root, servers["pi"]["env"]["BLOB_TOKEN"])
                clients.append(pi)
                resumed = pi.tool("blob_resume", {"task": "cursor-to-pi"})
                assert pi.tool("blob_get", {"uri": resumed["checkpoint"]["artifacts"][0]["uri"]})["content"] == "Hello from Cursor"
                pi.tool("blob_checkpoint", {"task": "pi-to-cursor", "status": "in_progress",
                    "summary": "Pi reply", "next_action": "Continue", "auto_context": False, "if_version": 0})
            assert cursor.tool("blob_resume", {"task": "pi-to-cursor"})["checkpoint"]["task"] == "pi-to-cursor"
            cursor.tool("blob_put", {"namespace": "private", "name": "blocked", "content": "test"}, error="forbidden")
            print("PASS: Cursor/Pi configs, backups, skill discovery paths, idempotency and bidirectional MCP handoff")
        finally:
            for client in clients:
                client.close()
            subprocess.run([BINARY, "daemon", "stop", "--json"], env=env, capture_output=True, timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pi-runtime", help="npm prefix containing @earendil-works/pi-coding-agent@1.10.0")
    main(parser.parse_args().pi_runtime)
