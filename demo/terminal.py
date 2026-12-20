#!/usr/bin/env python3
"""Check recovery display in disposable lockers without logging their phrases."""
import json
import os
import pathlib
if os.name != "nt":
    import pty, termios
import select
import subprocess
import tempfile
import time


def show_phrase(binary, env):
    """Use a real terminal for the explicit recovery confirmation; never log words."""
    if os.name == "nt":
        import re
        from winpty import PtyProcess
        process = PtyProcess.spawn([binary, "phrase", "show", "--json"], env=env, dimensions=(30, 512))
        try:
            process.write("show my phrase\r")
            output = ""
            while True:
                try:
                    output += process.read()
                except EOFError:
                    break
            output = re.sub(r"\x1b\[[0-?]*[ -/]*[@-~]", "", output)
            return json.JSONDecoder().raw_decode(output[output.index("{"):])[0]["phrase"]
        finally:
            process.close()
    master, slave = pty.openpty()
    process = None
    try:
        process = subprocess.Popen([binary, 'phrase', 'show', '--json'], env=env,
                                   stdin=slave, stdout=slave, stderr=subprocess.PIPE)
        os.write(master, b'show my phrase\n')
        chunks = []
        deadline = time.monotonic() + 15
        while process.poll() is None:
            if time.monotonic() > deadline:
                raise TimeoutError('Phrase confirmation timed out')
            if select.select([master], [], [], .1)[0]:
                chunks.append(os.read(master, 65536))
        while select.select([master], [], [], 0)[0]:
            chunks.append(os.read(master, 65536))
        assert process.returncode == 0, 'Terminal phrase confirmation failed'
        output = b''.join(chunks).decode()
        # The terminal echoes the confirmation before the JSON response.
        return json.loads(output[output.index('{'):])['phrase']
    finally:
        if process is not None:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
            process.stderr.close()
        os.close(master)
        os.close(slave)


def check_recovery_display(binary):
    with tempfile.TemporaryDirectory(prefix='blob-terminal-') as temp:
        for columns in ([None] if os.name == "nt" else [24, 40, 80, None]):
            env = {**os.environ, 'BLOB_HOME': str(pathlib.Path(temp) / str(columns)),
                   'BLOB_BINARY': binary}
            env.pop('BLOB_TOKEN', None)
            env.pop('BLOB_MASTER_SECRET', None)
            env.pop('BLOB_PASSPHRASE', None)
            master = slave = None
            process = None
            try:
                if columns is not None:
                    master, slave = pty.openpty()
                    termios.tcsetwinsize(slave, (24, columns))
                process = subprocess.Popen(
                    [binary, 'init', '--yes', '--insecure-file-key'], env=env,
                    stdout=slave if slave is not None else subprocess.PIPE,
                    stderr=subprocess.PIPE, text=True, encoding="utf8",
                )
                if slave is not None:
                    # Drain while the child runs: macOS PTYs can fill before
                    # init exits. Also drain stderr so neither pipe can block.
                    chunks = []
                    deadline = time.monotonic() + 30
                    readers = [master, process.stderr.fileno()]
                    while process.poll() is None:
                        if time.monotonic() >= deadline:
                            raise TimeoutError('Display initialization timed out')
                        for fd in select.select(readers, [], [], 0.1)[0]:
                            data = os.read(fd, 65536)
                            if fd == master:
                                chunks.append(data)
                            elif not data:
                                readers.remove(fd)
                    # Keep the slave open until output is drained; no EOF is needed.
                    while select.select([master], [], [], 0)[0]:
                        chunks.append(os.read(master, 65536))
                    output = b''.join(chunks).decode()
                else:
                    output, _ = process.communicate(timeout=30)
                assert process.returncode == 0, 'Display initialization failed'
                lines = output.splitlines()
                start = next(i for i, line in enumerate(lines) if line.startswith('┌'))
                end = next(i for i, line in enumerate(lines) if line.startswith('└'))
                box = lines[start:end + 1]
                expected_width = min(columns or 60, 60)
                assert all(len(line) == expected_width for line in box), 'Misaligned recovery box'
                words = []
                for row in box[1:-1]:
                    assert row.startswith('│ ') and row.endswith(' │'), 'Missing side border'
                    words.extend(row[2:-2].split())
                assert len(words) == 24, 'Expected exactly 24 whole words'
                saved = subprocess.run(
                    [binary, 'phrase', 'show', '--json'], env=env,
                    input='show my phrase\n', capture_output=True, text=True, timeout=10,
                )
                assert saved.returncode == 4, 'Redirected phrase disclosure should be rejected'
                assert ' '.join(words) == show_phrase(binary, env), 'Phrase order changed'
            finally:
                if process is not None and process.poll() is None:
                    process.kill()
                    process.wait(timeout=10)
                for fd in [master, slave]:
                    if fd is not None:
                        os.close(fd)
                subprocess.run([binary, 'daemon', 'stop', '--json'], env=env,
                               capture_output=True, timeout=10)
    print('PASS: recovery display and terminal confirmation preserve words')


if __name__ == '__main__':
    check_recovery_display(str(pathlib.Path(
        os.environ.get('BLOB_BINARY', 'target/debug/blob')).resolve()))
