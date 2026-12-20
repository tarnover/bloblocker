#!/usr/bin/env python3
"""Exercise a real legacy binary and the new CLI using a disposable locker.

Set BLOB_TEST_LEGACY_BINARY to an earlier release, and BLOB_BINARY to this build.
"""
from contextlib import closing
import json
import os
import pathlib
import shutil
import subprocess
import tempfile
import time

import e2e


def main():
    if not __debug__:
        raise SystemExit('Run with Python assertions enabled.')
    current = str(pathlib.Path(os.environ.get('BLOB_BINARY', 'target/debug/blob')).resolve())
    legacy = os.environ.get('BLOB_TEST_LEGACY_BINARY')
    if not legacy:
        raise SystemExit('Set BLOB_TEST_LEGACY_BINARY to an earlier release binary.')
    legacy = str(pathlib.Path(legacy).resolve())
    with tempfile.TemporaryDirectory(prefix='blob-migration-') as directory:
        root = pathlib.Path(directory)
        store = root / 'store'
        env = {**os.environ, 'BLOB_HOME': str(root / 'home')}
        for name in ('BLOB_TOKEN', 'BLOB_MASTER_SECRET', 'BLOB_PASSPHRASE'):
            env.pop(name, None)

        def cli(binary, *args, data=None, denied=False):
            result = subprocess.run([binary, *args, '--json'], input=data, text=True,
                                    capture_output=True, timeout=40,
                                    env={**env, 'BLOB_BINARY': binary})
            # Never print init output: it contains the disposable recovery phrase.
            if denied:
                assert result.returncode != 0, args[0]
                return None
            elif result.returncode:
                raise AssertionError(f'{args[0]} failed ({result.returncode})')
            return json.loads(result.stdout)

        def mcp(binary):
            e2e.BINARY = binary
            token = (root / 'home' / 'admin.token').read_text().strip()
            return closing(e2e.MCP({**env, 'BLOB_BINARY': binary}, root, token))

        def stop(binary):
            cli(binary, 'daemon', 'stop')
            for _ in range(100):
                if not (root / 'home/run/daemon.pid').exists():
                    return
                time.sleep(0.05)
            raise RuntimeError('Test daemon failed to stop')

        try:
            cli(legacy, 'init', '--yes', '--insecure-file-key', '--path', str(store))
            with mcp(legacy) as client:
                key = {'namespace': 'projects/legacy', 'name': 'note'}
                note = client.tool('blob_put', {**key, 'content': 'legacy content', 'if_version': 0})
                pinned = note['uri'] + '@1'
                client.tool('blob_checkpoint', {
                    'task': 'upgrade', 'status': 'in_progress', 'summary': 'Before migration',
                    'next_action': 'Verify the note', 'artifacts': [{'uri': pinned}], 'if_version': 0,
                })
                client.tool('blob_put', {**key, 'content': 'second revision', 'if_version': 1})
            stop(legacy)
            backup = shutil.copytree(store, root / 'backup')
            before = [p.relative_to(backup) for p in (backup / 'ns').rglob('*') if p.is_file()]
            assert before
            assert cli(current, 'doctor', '--migrate-namespace-keys', '--migrate-catalogues')['format_version'] == 2
            assert cli(current, 'get', 'projects/legacy/note')['content'] == 'second revision'
            assert all((store / path).read_bytes() == (backup / path).read_bytes() for path in before)
            assert cli(current, 'doctor', '--migrate-catalogues')['format_version'] == 2
            stop(current)
            # The activated index is deliberately incompatible with earlier clients.
            cli(legacy, 'get', 'projects/legacy/note', denied=True)
            assert cli(current, 'get', 'projects/legacy/note')['content'] == 'second revision'
            with mcp(current) as client:
                saved = client.tool('blob_resume', {'task': 'upgrade'})
                assert saved['checkpoint']['summary'] == 'Before migration'
                artifact = saved['artifacts'][0]
                assert artifact['exists'] and artifact['uri'] == pinned and artifact['version'] == 1
                assert client.tool('blob_get', {'uri': pinned})['content'] == 'legacy content'
            cli(current, 'put', 'projects/legacy/note', data='after migration')
            assert cli(current, 'get', 'projects/legacy/note')['content'] == 'after migration'
            print('PASS: catalogue migration, unchanged payloads, pinned MCP resume, restart and old-client rejection')
        finally:
            subprocess.run([current, 'daemon', 'stop', '--json'], env={**env, 'BLOB_BINARY': current},
                           capture_output=True, timeout=10)


if __name__ == '__main__':
    main()
