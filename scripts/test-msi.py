#!/usr/bin/env python3
"""Exercise MSI lifecycle and setup on a disposable Windows CI user profile."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import queue
import re
import subprocess
import sys
import tempfile
import threading
import time
import tomllib

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('package_msi', ROOT / 'scripts/package-msi.py')
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)


def guided_setup(script, env, install_skills=True, connect_pi=True):
    from winpty import PtyProcess
    terminal = PtyProcess.spawn(['cmd.exe', '/D', '/C', str(script)], env=env, dimensions=(40, 180))
    chunks = queue.Queue()

    def read():
        try:
            while True:
                chunks.put(terminal.read())
        except (EOFError, OSError):
            chunks.put(None)

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    output = plain = ''
    deadline = time.monotonic() + 90
    selected = paused = False
    skill_answered = False
    menus = 0
    answered = set()
    try:
        while time.monotonic() < deadline:
            try:
                chunk = chunks.get(timeout=.5)
            except queue.Empty:
                continue
            if chunk is None:
                break
            output += chunk
            plain = re.sub(r'\x1b\[[0-?]*[ -/]*[@-~]', '', output)
            assert 'Setup stopped.' not in plain, 'Guided setup reported a connection or locker failure'
            # Answer only the recovery checks for this disposable locker. Never log its words.
            box = re.search(r'┌[^┘]+┘', plain)
            words = re.findall(r'[a-z]+', ' '.join(re.findall(r'│ (.*?) │', box[0]))) if box else []
            for match in re.finditer(r'Word #(\d+):', plain):
                index = int(match[1])
                if index not in answered:
                    assert len(words) == 24, 'Recovery phrase was not displayed intact'
                    terminal.write(words[index - 1] + '\r')
                    answered.add(index)
            if 'Install handoff skills for coding agents? [1=Yes, 2=No]:' in plain and not skill_answered:
                terminal.write('1' if install_skills else '2')
                skill_answered = True
            shown_menus = plain.count('Choose 1-8:')
            if shown_menus > menus:
                selected = not connect_pi or menus > 0
                terminal.write('8' if selected else '7')
                menus = shown_menus
            if 'Press any key' in plain and not paused:
                terminal.write('\r')
                paused = True
        else:
            raise TimeoutError(f'Guided setup did not finish (word checks={len(answered)}, '
                               f'skills={skill_answered}, menus={menus}, finish={paused})')
        assert skill_answered and selected and 'Locker check passed.' in plain, \
            f'Guided setup did not complete (word checks={len(answered)}, app menu={selected}, finish={paused})'
        assert 'Hello from Blob' in plain, 'First-use result was not displayed'
        return re.search(r'Use Blob to read (hello-[0-9-]+\.txt)', plain)[1]
    finally:
        terminal.close()
        reader.join(timeout=5)


def main(args):
    if os.name != 'nt' or not args.allow_install:
        raise ValueError('Requires Windows and --allow-install on a disposable user profile')
    import winreg
    sys.path.insert(0, str(ROOT / 'demo'))
    from windows import check_bundled_runtime, remove_test_entry

    install = Path(os.environ['LOCALAPPDATA']) / 'Programs/blob.locker'
    menu = Path(os.environ['APPDATA']) / 'Microsoft/Windows/Start Menu/Programs/blob.locker'
    assert not install.exists() and not menu.exists(), 'Refusing to alter an existing installation'
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r'Software\Tarnover\BlobLocker\Installer'):
            raise AssertionError('An MSI installation is already registered')
    except FileNotFoundError:
        pass
    args.logs.mkdir(parents=True, exist_ok=True)
    source = args.binary.resolve()
    msi = args.msi.resolve()
    expected_hash = hashlib.sha256(source.read_bytes()).digest()
    # The fast packaging workflow uses an older signed binary without Pi.
    # CI and release jobs exercise the new connector with their built binary.
    connect_help = subprocess.check_output([str(source), 'connect', '--help'],
                                           encoding='utf8', timeout=10)
    has_pi = bool(re.search(r'\bpi\b', connect_help))
    old_version = '0.0.1'
    assert tuple(map(int, package.product_version(args.version).split('.'))) > (0, 0, 199)

    def msiexec(operation, archive, label, success=True):
        # msiexec requires explicit quotes around paths containing spaces.
        command = f'msiexec.exe {operation} "{archive}" /qn /norestart /L*v "{args.logs.resolve() / (label + ".log")}"'
        result = subprocess.run(command, timeout=180)
        assert (result.returncode == 0) if success else (result.returncode in (1603, 1638)), \
            f'{label}: unexpected MSI exit {result.returncode}; see installer log'
        if not success:
            data = (args.logs / (label + '.log')).read_bytes()
            log = data.decode('utf-16' if data.startswith(b'\xff\xfe') else 'utf8', errors='replace')
            assert 'A newer version of Blob is already installed.' in log, 'Expected downgrade launch condition'

    def path_parts():
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, 'Environment') as key:
            return [os.path.normcase(os.path.normpath(p)) for p in winreg.QueryValueEx(key, 'Path')[0].split(';') if p]

    before_path = path_parts()
    own_path = os.path.normcase(os.path.normpath(str(install)))
    assert own_path not in before_path, 'Refusing to modify a preexisting PATH entry'
    with tempfile.TemporaryDirectory(prefix='blob-msi-test-') as directory:
        root = Path(directory)
        home = root / 'locker space \u2603'
        env = {**os.environ, 'BLOB_HOME': str(home)}
        for name in ('BLOB_TOKEN', 'BLOB_MASTER_SECRET', 'BLOB_PASSPHRASE'):
            env.pop(name, None)
        older = root / 'older.msi'
        package.build(source, old_version, older)
        active = None

        def cli(binary, *arguments):
            result = subprocess.run([str(binary), *arguments, '--json'], env=env,
                                    capture_output=True, encoding='utf8', timeout=35)
            assert result.returncode == 0, f'CLI {arguments[:2]} failed (exit {result.returncode})'
            return json.loads(result.stdout)

        def stop():
            if not (home / 'run/daemon.pid').exists():
                return
            cli(source, 'daemon', 'stop')
            deadline = time.monotonic() + 10
            while (home / 'run/daemon.pid').exists():
                assert time.monotonic() < deadline, 'Daemon did not stop'
                time.sleep(.1)

        try:
            msiexec('/i', older, 'install')
            active = older
            assert hashlib.sha256((install / 'blob.exe').read_bytes()).digest() == expected_hash
            assert (install / 'vcruntime140.dll').is_file(), 'App-local Visual C++ runtime is missing'
            assert path_parts().count(own_path) == 1
            assert (menu / 'Set up Blob.lnk').is_file()
            assert (menu / 'Blob documentation.lnk').is_file()
            sentinel = install / 'user-file.txt'
            sentinel.write_text('keep user files')

            env['PI_CODING_AGENT_DIR'] = str(root / 'pi')
            note = guided_setup(install / 'blob-setup.cmd', env, connect_pi=has_pi)
            skill = root / 'pi/skills/blob/SKILL.md'
            if has_pi:
                assert skill.read_bytes() == (ROOT / 'skills/blob/SKILL.md').read_bytes()
            settings = tomllib.loads((home / 'config.toml').read_text(encoding='utf8'))
            assert settings['secret_mode'] == 'keyring', 'Expected native Credential Manager storage'
            check_bundled_runtime(home, install)
            assert cli(source, 'get', 'getting-started/' + note)['content'].strip() == 'Hello from Blob'
            config = root / 'client/config.json'
            cli(install / 'blob.exe', 'connect', 'claude-desktop', '--config-file', str(config))
            saved_config = config.read_bytes()
            saved_locker = (home / 'config.toml').read_bytes()
            stop()
            print('PASS: per-user install, PATH, shortcuts, guided initialization and client setup')

            # Force replacement of an unversioned executable during major upgrade.
            (install / 'blob.exe').write_bytes(b'old installation fixture')
            msiexec('/i', msi, 'upgrade')
            active = msi
            assert hashlib.sha256((install / 'blob.exe').read_bytes()).digest() == expected_hash
            assert path_parts().count(own_path) == 1
            assert (home / 'config.toml').read_bytes() == saved_locker
            assert config.read_bytes() == saved_config
            assert cli(install / 'blob.exe', 'get', 'getting-started/' + note)['content'].strip() == 'Hello from Blob'
            stop()
            print('PASS: upgrade replaces the binary and preserves lockers, credentials and client settings')

            (install / 'blob-setup.cmd').unlink()
            msiexec('/fa', msi, 'repair')
            assert (install / 'blob-setup.cmd').is_file()
            assert path_parts().count(own_path) == 1
            msiexec('/i', older, 'downgrade', success=False)
            assert hashlib.sha256((install / 'blob.exe').read_bytes()).digest() == expected_hash
            # Existing-locker setup must also succeed without asking for another phrase.
            if has_pi:
                skill.write_text('Keep this customized skill')
            guided_setup(install / 'blob-setup.cmd', env, install_skills=False, connect_pi=has_pi)
            if has_pi:
                assert skill.read_text() == 'Keep this customized skill', 'Declining skills changed an existing skill'
            stop()
            print('PASS: repair, downgrade rejection and setup with an existing locker')

            msiexec('/x', msi, 'uninstall')
            active = None
            assert not (install / 'blob.exe').exists() and not (install / 'blob-setup.cmd').exists()
            assert not (install / 'vcruntime140.dll').exists()
            assert not menu.exists()
            assert path_parts() == before_path
            try:
                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r'Software\Tarnover\BlobLocker\Installer'):
                    raise AssertionError('Installer registry key survived uninstall')
            except FileNotFoundError:
                pass
            assert sentinel.read_text() == 'keep user files'
            assert config.read_bytes() == saved_config
            assert (home / 'config.toml').read_bytes() == saved_locker
            assert cli(source, 'get', 'getting-started/' + note)['content'].strip() == 'Hello from Blob'
            print('PASS: uninstall removes installed files and PATH while retaining user data and credentials')
        finally:
            stop()
            if active is not None:
                msiexec('/x', active, 'cleanup')
            if (home / 'config.toml').exists():
                settings = tomllib.loads((home / 'config.toml').read_text(encoding='utf8'))
                if settings['secret_mode'] == 'keyring':
                    remove_test_entry(settings['locker_id'])
                    remove_test_entry((home / 'admin.keyring').read_text())
            sentinel = install / 'user-file.txt'
            if sentinel.exists():
                sentinel.unlink()
            if install.exists():
                install.rmdir()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--msi', type=Path, default=ROOT / 'dist' / package.MSI_NAME)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--version', default=tomllib.loads((ROOT / 'Cargo.toml').read_text())['workspace']['package']['version'])
    parser.add_argument('--logs', type=Path, default=ROOT / 'msi-logs')
    parser.add_argument('--allow-install', action='store_true')
    main(parser.parse_args())
