#!/usr/bin/env python3
"""Check the Symbiont connector and daemon broker with disposable credentials."""
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import tomllib

from e2e import BINARY, MCP


class Broker:
    def __init__(self, path, token):
        self.socket = None
        if os.name == 'nt':
            self.file = open(path, 'r+b', buffering=0)
        else:
            self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.socket.settimeout(15)
            self.socket.connect(path)
            self.file = self.socket.makefile('rwb', buffering=0)
        self.id = 0
        self.call('auth.hello', {'token': token})

    def call(self, method, params, error=None):
        self.id += 1
        self.file.write((json.dumps({'jsonrpc': '2.0', 'id': self.id, 'method': method,
                                    'params': params, 'run_id': 'fixture-run'}) + '\n').encode())
        reply = json.loads(self.file.readline(2 * 1024 * 1024))
        assert reply['id'] == self.id
        if error:
            assert reply['error']['data']['code'] == error
            return None
        assert 'result' in reply, reply.get('error', {}).get('data', {}).get('code')
        return reply['result']

    def tool(self, name, arguments, error=None):
        return self.call('mcp.call', {'name': name, 'arguments': arguments}, error=error)

    def close(self):
        self.file.close()
        if self.socket:
            self.socket.close()


def main():
    with tempfile.TemporaryDirectory(prefix='blob-symbi-', dir=None if os.name == 'nt' else '/tmp') as temp:
        root = Path(temp).resolve()
        env = {**os.environ, 'BLOB_HOME': str(root / 'locker'), 'BLOB_BINARY': BINARY}
        for name in ('BLOB_TOKEN', 'BLOB_MASTER_SECRET', 'BLOB_PASSPHRASE', 'BLOB_RUN_ID'):
            env.pop(name, None)
        clients = []

        def cli(*args, code=0):
            p = subprocess.run([BINARY, *args, '--json'], cwd=root, env=env,
                               text=True, capture_output=True, timeout=30)
            assert p.returncode == code, (args[:2], p.returncode, p.stderr)
            return json.loads(p.stdout)

        try:
            cli('init', '--yes', '--insecure-file-key')
            config = root / 'mcp-config.toml'
            original = '[servers.other]\ncommand = "existing"\n'
            config.write_text(original)
            connect = ('connect', 'symbiont', '--scope', 'projects/demo:rw',
                       '--scope', 'checkpoints/demo:rw')
            result = cli(*connect)
            assert Path(result['backup']).read_text() == original
            assert len(result['tools_created']) == 5
            parsed = tomllib.loads(config.read_text())
            assert parsed['servers']['other']['command'] == 'existing'
            spec = parsed['servers']['blob']
            token = json.loads(Path(spec['blob']['token_file']).read_text())['token']
            assert token not in config.read_text() and 'BLOB_HOME' not in config.read_text()
            assert len(list((root / 'tools').glob('blob_*.clad.toml'))) == 5
            manifest = root / 'tools/blob_list.clad.toml'
            manifest.write_text(manifest.read_text() + '\n# Operator customization\n')
            repeat = cli(*connect)
            assert not repeat['changed'] and repeat['tools_created'] == []
            assert '# Operator customization' in manifest.read_text()
            saved_token = Path(spec['blob']['token_file']).read_bytes()
            bad = root / 'bad.toml'
            bad.write_text('servers = 1\n')
            cli(*connect, '--config-file', str(bad), code=2)
            assert Path(spec['blob']['token_file']).read_bytes() == saved_token
            ci_config = root / 'ci/mcp-config.toml'
            ci = cli('connect', 'symbiont', '--config-file', str(ci_config),
                     '--token-env', 'BLOB_CI_TOKEN')
            assert ci['configured']
            ci_blob = tomllib.loads(ci_config.read_text())['servers']['blob']['blob']
            assert ci_blob['token_env'] == 'BLOB_CI_TOKEN' and 'token_file' not in ci_blob
            assert token not in ci_config.read_text()
            assert Path(spec['blob']['token_file']).read_bytes() == saved_token
            cli('connect', 'symbiont', '--token-env', 'invalid-name', code=2)
            cli('connect', 'cursor', '--token-env', 'BLOB_CI_TOKEN', code=2)
            other = cli('connect', 'symbiont', '--config-file', str(root / 'other/mcp-config.toml'),
                        '--scope', 'projects/other:rw')
            assert other['token_name'] != result['token_name']
            assert Path(spec['blob']['token_file']).read_bytes() == saved_token
            broker = Broker(spec['blob']['socket'], token)
            clients.append(broker)
            mcp = MCP(env, root, token)
            clients.append(mcp)
            signed = broker.call('mcp.tools', {})['tools']
            stdio = mcp.call('tools/list', {})['result']['tools']
            assert {t['name']: t['inputSchema'] for t in signed} == {t['name']: t['inputSchema'] for t in stdio}
            first = broker.tool('blob_put', {'namespace': 'projects/demo', 'name': 'findings', 'content': 'version one', 'if_version': 0})
            broker.tool('blob_put', {'namespace': 'projects/demo', 'name': 'findings', 'content': 'stale', 'if_version': 0}, error='conflict')
            broker.tool('blob_put', {'namespace': 'projects/private', 'name': 'secret', 'content': 'no'}, error='forbidden')
            broker.tool('blob_put', {'namespace': 'projects/demo', 'name': 'source', 'source': str(config)}, error='forbidden')
            broker.tool('blob_get', {'uri': first['uri'], 'save_to': str(root / 'stolen')}, error='forbidden')
            broker.tool('blob_get', {'uri': first['uri'], 'max_tokens': 32769}, error='too_large')
            broker.tool('admin.export', {}, error='invalid_argument')
            checkpoint = {'task': 'handoff', 'namespace': 'checkpoints/demo', 'status': 'in_progress',
                          'summary': 'Findings saved', 'next_action': 'Review the pinned evidence',
                          'artifacts': [{'uri': first['uri'] + '@1'}], 'if_version': 0, 'auto_context': False}
            broker.tool('blob_checkpoint', {**checkpoint, 'auto_context': True}, error='invalid_argument')
            broker.tool('blob_checkpoint', checkpoint)
            broker.tool('blob_put', {'namespace': 'projects/demo', 'name': 'findings', 'content': 'version two', 'if_version': 1})
            resumed = mcp.tool('blob_resume', {'task': 'handoff', 'namespace': 'checkpoints/demo'})
            assert resumed['artifacts'][0]['uri'].endswith('@1')
            assert mcp.tool('blob_get', {'uri': resumed['artifacts'][0]['uri']})['content'] == 'version one'
            reader = cli('token', 'create', '--name', 'checkpoint-reader', '--scope', 'checkpoints/demo:r')['token']
            restricted = Broker(spec['blob']['socket'], reader)
            clients.append(restricted)
            hidden = restricted.tool('blob_resume', {'task': 'handoff', 'namespace': 'checkpoints/demo'})['artifacts'][0]
            assert not hidden['exists'] and not hidden['accessible']
            restricted.tool('blob_get', {'uri': first['uri']}, error='forbidden')
            scoped = restricted.tool('blob_list', {})['namespaces']
            assert all(n['namespace'] == 'checkpoints/demo' for n in scoped)
            assert not (root / 'stolen').exists()
        finally:
            for client in reversed(clients):
                client.close()
            subprocess.run([BINARY, 'daemon', 'stop'], env=env, capture_output=True, timeout=15)
    print('PASS: Symbiont configuration, signed broker tools, pinned handoffs and scope denials')


if __name__ == '__main__':
    main()
