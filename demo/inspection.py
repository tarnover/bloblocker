#!/usr/bin/env python3
"""Exercise history, diffs and local activity through the real CLI and daemon."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

BINARY = str(Path(os.environ.get('BLOB_BINARY', 'target/debug/blob')).resolve())


def main():
    with tempfile.TemporaryDirectory(prefix='blob-inspection-', dir=None if os.name == 'nt' else '/tmp') as temp:
        home = Path(temp) / 'home'
        env = {**os.environ, 'BLOB_HOME': str(home)}
        for name in ('BLOB_TOKEN', 'BLOB_MASTER_SECRET', 'BLOB_PASSPHRASE', 'BLOB_RUN_ID'):
            env.pop(name, None)

        def cli(*args, content=None, json_output=True, code=0, overrides=None):
            command = [BINARY, *args, *(['--json'] if json_output else [])]
            result = subprocess.run(command, input=content, text=True, capture_output=True,
                                    env={**env, **(overrides or {})}, timeout=30)
            assert result.returncode == code, (args[:2], result.returncode, result.stderr)
            return json.loads(result.stdout) if json_output else result.stdout

        try:
            cli('init', '--yes', '--insecure-file-key')
            token = cli('token', 'create', '--name', 'reviewer', '--scope', 'projects/demo:rw')['token']
            actor = {'BLOB_TOKEN': token, 'BLOB_RUN_ID': 'run-123'}
            first = cli('put', 'projects/demo/findings.txt', content='CANARY-PRIVATE\none\n', overrides=actor)
            cli('put', 'projects/demo/findings.txt', '--if-version', '1',
                content='CANARY-PRIVATE\ntwo\n\x1b[2J\n', overrides=actor)
            history = cli('log', first['uri'], overrides=actor)
            assert len(history['versions']) == 2
            assert 'reviewer' in cli('log', first['uri'], json_output=False, overrides=actor)
            diff = cli('diff', first['uri'], overrides=actor)
            assert diff['from'] == 1 and diff['to'] == 2 and diff['changed'] and not diff['binary']
            assert '-one' in diff['diff'] and '+two' in diff['diff']
            text = cli('diff', first['uri'], json_output=False, overrides=actor)
            assert '\x1b' not in text and '\\u{1b}' in text
            assert not cli('diff', first['uri'], '--from', '1', '--to', '1', overrides=actor)['changed']
            cli('diff', first['uri'], '--from', '99', overrides=actor, code=5)
            cli('diff', first['uri'] + '@1', overrides=actor, code=2)
            cli('put', 'projects/demo/binary', content='a\0b', overrides=actor)
            cli('put', 'projects/demo/binary', content='a\0c', overrides=actor)
            assert cli('diff', 'projects/demo/binary', overrides=actor)['binary']
            cli('log', overrides=actor, code=4)
            cli('gc', overrides=actor, code=4)
            activity = cli('log', '--agent', 'reviewer', '--run-id', 'run-123', '--limit', '3')
            assert len(activity['entries']) == 3 and activity['truncated']
            assert all(e['agent'] == 'reviewer' and e['run_id'] == 'run-123' for e in activity['entries'])
            assert all('uri' not in e and 'namespace' not in e for e in activity['entries'])
            assert cli('log', '--run-id', 'missing')['entries'] == []
            assert 'CANARY-PRIVATE' not in (home / 'audit.log').read_text()
            assert token not in (home / 'audit.log').read_text()
            guess = 'blob_at_' + 'x' * 8 + '_' + 'y' * 32
            cli('ls', overrides={'BLOB_TOKEN': guess}, code=4)
            cli('token', 'revoke', 'reviewer')
            cli('ls', overrides=actor, code=4)
            rejected = [e for e in cli('log')['entries'] if e['op'] == 'auth.hello']
            assert [(e['agent'], e['result']) for e in rejected] == [('reviewer', 'forbidden'), (None, 'forbidden')]
            log = (home / 'audit.log').read_text()
            assert guess not in log and token not in log
            cli('status', overrides={'BLOB_RUN_ID': 'bad\nlabel'}, code=2)
            assert 'Expired objects:' in cli('gc', json_output=False)
            assert set(cli('gc')) == {'tombstoned', 'pruned'}
        finally:
            subprocess.run([BINARY, 'daemon', 'stop'], env=env, capture_output=True, timeout=15)
    print('PASS: pinned diffs, history, scoped activity, run correlation, safe output and GC')


if __name__ == '__main__':
    main()
