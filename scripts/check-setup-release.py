#!/usr/bin/env python3
"""Check installed release connections without changing real app configurations."""
import json
import os
import re
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / 'demo'))
import e2e

binary = str(Path(sys.argv[1]).resolve())
e2e.BINARY = binary
version_output = subprocess.check_output([binary, '--version'], text=True, timeout=10)
version = re.search(r'\b(\d+)\.(\d+)\.(\d+)\b', version_output)
assert version, 'Cannot determine installed Blob version'
has_antigravity = tuple(map(int, version.groups())) >= (0, 1, 2)
connect_help = subprocess.check_output([binary, 'connect', '--help'], text=True, timeout=10)
has_pi = bool(re.search(r'\bpi\b', connect_help))
# Keep Unix socket paths short on macOS. This locker contains only disposable data.
with tempfile.TemporaryDirectory(prefix='blob-setup-', dir='/tmp') as folder:
    root = Path(folder)
    env = {**os.environ, 'BLOB_HOME': str(root / 'locker')}
    for name in ('BLOB_MASTER_SECRET', 'BLOB_TOKEN'):
        env.pop(name, None)

    def run(*args):
        result = subprocess.run([binary, *args], env=env, capture_output=True, text=True, timeout=30)
        if result.returncode:
            raise RuntimeError(f'blob {args[0]} failed (exit {result.returncode})')
        return json.loads(result.stdout)

    try:
        run('--json', 'init', '--yes', '--insecure-file-key')
        # Exercise the installer's real first-use routine with this disposable locker.
        definitions, _ = (ROOT / 'scripts/install-github-release.sh').read_text().rsplit('\nmain "$@"', 1)
        work = root / 'first-use'
        work.mkdir()
        script = definitions + '\nblob=$1; work=$2; system=$(uname -s); connected_clients=" claude-desktop"; first_use\n'
        check = subprocess.run(['sh', '-c', script, 'first-use-check', binary, str(work)],
                               env=env, capture_output=True, text=True, timeout=30)
        assert check.returncode == 0, 'Installer first-use check failed'
        assert 'Locker check passed' in check.stdout
        note_name = re.search(r'name "(hello-[A-Za-z0-9]+\.txt)"', check.stdout).group(1)
        expected = (work / note_name.removesuffix('.txt')).read_text()
        assert expected.strip() in check.stdout, 'Expected result was not shown'
        print('PASS: first-use save/read check and expected result')
        clients = [(client, None) for client in ('claude-desktop', 'claude-code', 'codex', 'opencode', 'cursor')]
        if has_antigravity:
            clients.append(('antigravity', None))
        if has_pi:
            clients.append(('pi', None))
        for client, layout in clients + [('opencode', 'v1'), ('opencode', 'v2')]:
            label = client + (f' {layout}' if layout else '')
            config = root / label / ('config.toml' if client == 'codex' else 'config.json')
            skills = root / label / 'skills'
            args = ['connect', client, '--config-file', str(config)]
            if client in ('claude-code', 'codex', 'opencode', 'antigravity') or (has_pi and client in ('cursor', 'pi')):
                args += ['--skill', '--skill-dir', str(skills)]
            if layout:
                args += ['--opencode-format', layout]
            result = run(*args)
            assert result['configured'] is True, client
            content = config.read_bytes()
            parsed = tomllib.loads(content.decode()) if client == 'codex' else json.loads(content)
            if client == 'codex':
                server = parsed['mcp_servers']['blob']
            elif client == 'opencode':
                servers = parsed['mcp'] if layout == 'v1' or 'blob' in parsed['mcp'] else parsed['mcp']['servers']
                server = servers['blob']
            else:
                server = parsed['mcpServers']['blob']
            environment = server['environment'] if client == 'opencode' else server['env']
            assert all(isinstance(value, str) for value in environment.values()), client
            command = server['command']
            assert (command[0] if isinstance(command, list) else command) == binary, client
            assert run(*args)['configured'] is True, client
            assert config.read_bytes() == content, f'{client}: repeat connection changed config'
            if '--skill' in args:
                assert (skills / 'blob/SKILL.md').is_file(), client
            mcp = e2e.MCP({**env, **environment}, root, environment['BLOB_TOKEN'])
            try:
                note = mcp.tool('blob_get', {'namespace': 'getting-started', 'name': note_name})
                assert note['content'] == expected, label
                if client == 'claude-desktop':
                    mcp.tool('blob_put', {'namespace': 'getting-started', 'name': 'first-note.txt',
                                         'content': 'Hello from Blob', 'if_version': 0})
                handoff = mcp.tool('blob_get', {'namespace': 'getting-started', 'name': 'first-note.txt'})
                assert handoff['content'] == 'Hello from Blob', label
            finally:
                mcp.close()
            print(f'PASS: {label} configuration, first-use prompt and cross-session read')
    finally:
        subprocess.run([binary, 'daemon', 'stop'], env=env, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, timeout=15)
