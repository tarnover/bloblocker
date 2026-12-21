#!/usr/bin/env python3
"""Check setup prompts, platform selection and shell changes with isolated fixtures."""
import errno
import hashlib
import importlib.util
import io
import os
import re
from pathlib import Path
import select
import signal
import subprocess
import tarfile
import time
import unittest

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('signed_tests', ROOT / 'scripts/test-signed-release.py')
signed = importlib.util.module_from_spec(spec)
spec.loader.exec_module(signed)


class SetupTests(unittest.TestCase):
    def setUp(self):
        self.fixture = signed.SignedInstallerTests('test_authenticated_install')
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.root, self.env = self.fixture.root, self.fixture.env
        self.env.update(SHELL='/bin/zsh', ZDOTDIR=str(self.root / 'shell'),
                        BLOB_HOME=str(self.root / 'locker'), BLOB_TEST_CALLS=str(self.root / 'calls'))
        self.installer = ROOT / 'scripts/install-github-release.sh'
        self.profile = self.root / 'shell/.zshrc'
        self.profile.parent.mkdir()
        self.profile.write_text('# existing user configuration\n')
        self.downloads = self.root / 'downloads'
        self.env['BLOB_TEST_DOWNLOADS'] = str(self.downloads)
        self.fixture.command('curl', '''import os, pathlib, shutil, sys, urllib.parse
args=sys.argv[1:]
url=next(a for a in args if a.startswith('https://'))
assert args[args.index('--proto')+1] == '=https'
assert args[args.index('--proto-redir')+1] == '=https'
assert url.startswith(('https://github.com/tarnover/bloblocker/releases/download/', 'https://github.com/sigstore/cosign/releases/download/v3.1.5/'))
name=pathlib.PurePosixPath(urllib.parse.urlsplit(url).path).name
with open(os.environ['BLOB_TEST_DOWNLOADS'], 'a') as log: log.write(name+'\\n')
source=pathlib.Path(os.environ['BLOB_TEST_ASSETS']) / ('cosign-bootstrap' if name.startswith('cosign-') else name)
shutil.copyfile(source, args[args.index('--output')+1])
''')

    def run_setup(self, *args):
        return subprocess.run(['sh', str(self.installer), '--prefix', str(self.fixture.prefix), *args],
                              env=self.env, capture_output=True, text=True, timeout=20, start_new_session=True)

    def archive(self, target, binary=b'#!/bin/sh\nprintf "blob fixture\\n"\n'):
        path = self.fixture.assets / f'blob-{target}.tar.gz'
        with tarfile.open(path, 'w:gz') as archive:
            info = tarfile.TarInfo(f'blob-{target}/blob')
            info.mode, info.size = 0o755, len(binary)
            archive.addfile(info, io.BytesIO(binary))
        self.manifest()

    def manifest(self):
        (self.fixture.assets / 'SHA256SUMS').write_text(''.join(
            f'{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n'
            for p in sorted(self.fixture.assets.glob('blob-*.tar.gz'))))

    def fake_platform(self, system, machine, native_arm=False):
        self.fixture.command('uname', f'import sys\nprint({system!r} if sys.argv[1]=="-s" else {machine!r})\n')
        self.fixture.command('sysctl', f'print({"1" if native_arm else "0"!r})\n')

    def guided_binary(self):
        binary = b'''#!/bin/sh
set -eu
printf '%s\\n' "$*" >> "$BLOB_TEST_CALLS"
case "$1" in
  --version) printf 'blob fixture\\n' ;;
  init)
    printf 'Recovery word check: '
    IFS= read -r word
    [ "$word" = fixture-word ]
    mkdir -p "$BLOB_HOME"
    printf 'fixture locker\\n' > "$BLOB_HOME/config.toml" ;;
  connect)
    if [ "$2" = --help ]; then
      if [ "${BLOB_TEST_OLD_RELEASE:-}" != yes ]; then printf 'Clients: antigravity\\n'; fi
      if [ "${BLOB_TEST_OLD_RELEASE:-}" != yes ] && [ "${BLOB_TEST_PRE_PI:-}" != yes ]; then printf 'Clients: pi\\n'; fi
      exit 0
    fi
    if [ "${BLOB_TEST_CONNECT_FAIL:-}" = "$2" ]; then
      printf '{"configured":false,"token":"DO_NOT_ECHO"}\\n'
    else printf '{"configured":true}\\n'; fi ;;
  put)
    [ "${BLOB_TEST_NOTE_FAIL:-}" != write ] || exit 1
    [ "$4" = --if-version ] && [ "$5" = 0 ]
    target="$BLOB_HOME/notes/$2"
    [ ! -e "$target" ]
    mkdir -p "$(dirname "$target")"
    cp "$3" "$target" ;;
  get)
    [ "${BLOB_TEST_NOTE_FAIL:-}" != read ] || exit 1
    [ "$3" = --version ] && [ "$4" = 1 ]
    if [ "${BLOB_TEST_NOTE_FAIL:-}" = mismatch ]; then printf wrong;
    else cat "$BLOB_HOME/notes/$2"; fi ;;
  *) exit 2 ;;
esac
'''
        target = self.fixture.archive.name.removeprefix('blob-').removesuffix('.tar.gz')
        self.archive(target, binary)

    def terminal(self, exchanges, *args):
        # Real controlling terminal; the script itself arrives over a pipe.
        pid, fd = os.forkpty()
        if pid == 0:
            os.execve('/bin/sh', ['sh', '-c',
                                 'setup_script=$1; setup_prefix=$2; shift 2; '
                                 'cat "$setup_script" | sh -s -- --prefix "$setup_prefix" --no-modify-path "$@"',
                                 'setup-test', str(self.installer), str(self.fixture.prefix),
                                 *(args or ('--version', signed.TAG))], self.env)
        output = b''
        pending = list(exchanges)
        deadline = time.monotonic() + 20
        status = None
        try:
            while time.monotonic() < deadline:
                if select.select([fd], [], [], .1)[0]:
                    try:
                        chunk = os.read(fd, 65536)
                    except OSError as error:
                        if error.errno == errno.EIO:
                            break
                        raise
                    if not chunk:
                        break
                    output += chunk
                    if pending and pending[0][0].encode() in output:
                        _, response = pending.pop(0)
                        os.write(fd, response.encode() + b'\n')
                found, status = os.waitpid(pid, os.WNOHANG)
                if found:
                    pid = None
                    break
            self.assertFalse(pending, output.decode(errors='replace'))
            if pid:
                found, status = os.waitpid(pid, os.WNOHANG)
                if found:
                    pid = None
                else:
                    # Bound the wait even if a child closes the terminal early.
                    while time.monotonic() < deadline:
                        found, status = os.waitpid(pid, os.WNOHANG)
                        if found:
                            pid = None
                            break
                        time.sleep(.02)
                    self.assertIsNone(pid, output.decode(errors='replace'))
            return os.waitstatus_to_exitcode(status), output.decode(errors='replace')
        finally:
            if pid:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
            os.close(fd)

    def test_help_never_downloads(self):
        result = self.run_setup('--help')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.downloads.exists())

    def test_invalid_arguments_never_download(self):
        for args in [('--version', 'v0.1.0\nother'), ('--prefix', 'bad\rpath'),
                     ('--prefix', 'bad\npath'), ('--client', 'unknown'),
                     ('--client', 'cursor', '--no-setup'), ('--skill', '--no-skill'),
                     ('--no-skill', '--skill'), ('--skill', '--no-setup'),
                     ('--no-setup', '--no-skill'), ('--skill', signed.TAG)]:
            with self.subTest(args=args):
                result = self.run_setup(*args)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.downloads.exists())

    def test_platform_archives_and_rosetta(self):
        for system, machine, arm, target in [
            ('Linux', 'x86_64', False, 'x86_64-unknown-linux-gnu'),
            ('Linux', 'aarch64', False, 'aarch64-unknown-linux-gnu'),
            ('Darwin', 'x86_64', False, 'x86_64-apple-darwin'),
            ('Darwin', 'arm64', True, 'aarch64-apple-darwin'),
            ('Darwin', 'x86_64', True, 'aarch64-apple-darwin'),
        ]:
            with self.subTest(system=system, machine=machine, rosetta=arm):
                self.fake_platform(system, machine, arm)
                self.archive(target)
                result = self.run_setup('--no-setup', '--no-modify-path')
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f'blob-{target}.tar.gz', self.downloads.read_text())
                self.assertEqual(self.profile.read_text(), '# existing user configuration\n')

    def test_shell_path_is_quoted_backed_up_and_idempotent(self):
        self.fixture.prefix = self.root / "tools ' $(touch unexpected)"
        for _ in range(2):
            result = self.run_setup('--no-setup')
            self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.profile.read_text().count('# blob.locker'), 1)
        backups = list(self.profile.parent.glob('.zshrc.blob-backup.*'))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_text(), '# existing user configuration\n')
        loaded = subprocess.run(['sh', '-c', '. "$1"; printf "%s" "$PATH"', 'check', str(self.profile)],
                                cwd=self.root, capture_output=True, text=True, check=True)
        self.assertTrue(loaded.stdout.startswith(str(self.fixture.prefix / 'bin') + ':'))
        self.assertFalse((self.root / 'unexpected').exists())

    def test_symlinked_shell_profile_is_not_replaced(self):
        target = self.root / 'dotfiles'
        target.write_text('original\n')
        self.profile.unlink()
        self.profile.symlink_to(target)
        result = self.run_setup('--no-setup')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.profile.is_symlink())
        self.assertEqual(target.read_text(), 'original\n')

    def test_unattended_install_does_not_create_a_locker(self):
        self.guided_binary()
        result = self.run_setup('--no-modify-path')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.root / 'locker/config.toml').exists())
        self.assertEqual((self.root / 'calls').read_text(), '--version\n')

    def test_guided_pipe_connects_selected_apps_and_keeps_word_check(self):
        self.guided_binary()
        status, output = self.terminal([
            ('Choose numbers', '1,2,3,4,5,6,7'),
            ('Install the Blob handoff skill', ''),
            ('Create a new local locker?', ''),
            ('Recovery word check:', 'fixture-word'),
        ])
        self.assertEqual(status, 0, output)
        calls = (self.root / 'calls').read_text().splitlines()
        self.assertIn('init', calls)
        for client in ('claude-code', 'codex', 'opencode', 'antigravity', 'cursor', 'pi'):
            self.assertIn(f'connect {client} --skill', calls)
        self.assertIn('connect claude-desktop', calls)
        self.assertIn('6  Google Antigravity', output)
        self.assertIn('7  Pi', output)
        self.assertIn('Locker check passed', output)
        self.assertIn('Next: see it work in Claude Desktop', output)
        note = re.search(r'name "(hello-[A-Za-z0-9]+\.txt)"', output).group(1)
        stored = (self.root / 'locker/notes/getting-started' / note).read_text()
        self.assertIn(stored.strip(), output)
        self.assertIn('blob_get', output)
        self.assertIn('Approve the Blob tool call', output)

    def test_existing_locker_is_not_initialized_again(self):
        self.guided_binary()
        config = self.root / 'locker/config.toml'
        config.parent.mkdir()
        config.write_text('existing locker\n')
        status, output = self.terminal([], '--client', 'claude-desktop')
        self.assertEqual(status, 0, output)
        self.assertNotIn('init', (self.root / 'calls').read_text().splitlines())
        self.assertEqual(config.read_text(), 'existing locker\n')
        self.assertNotIn('Install the Blob handoff skill', output)

    def test_skill_choice_connects_without_modifying_skills_when_declined(self):
        self.guided_binary()
        config = self.root / 'locker/config.toml'
        config.parent.mkdir()
        config.write_text('existing locker\n')
        status, output = self.terminal([
            ('Choose numbers', '2 3 5 7'), ('Install the Blob handoff skill', 'n'),
        ])
        self.assertEqual(status, 0, output)
        calls = (self.root / 'calls').read_text().splitlines()
        for client in ('claude-code', 'codex', 'cursor', 'pi'):
            self.assertIn(f'connect {client}', calls)
            self.assertNotIn(f'connect {client} --skill', calls)
        self.assertIn('Locker check passed', output)

    def test_skill_flags_skip_prompt_and_apply_to_multiple_apps(self):
        self.guided_binary()
        config = self.root / 'locker/config.toml'
        config.parent.mkdir()
        config.write_text('existing locker\n')
        for flag, suffix in [('--skill', ' --skill'), ('--no-skill', '')]:
            with self.subTest(flag=flag):
                (self.root / 'calls').write_text('')
                status, output = self.terminal([], '--client', 'cursor', '--client', 'pi',
                                               '--client', 'claude-desktop', flag)
                self.assertEqual(status, 0, output)
                calls = (self.root / 'calls').read_text().splitlines()
                self.assertIn('connect cursor' + suffix, calls)
                self.assertIn('connect pi' + suffix, calls)
                self.assertIn('connect claude-desktop', calls)
                self.assertNotIn('Install the Blob handoff skill', output)

    def test_unsupported_explicit_skill_fails_before_locker_creation(self):
        self.guided_binary()
        self.env['BLOB_TEST_PRE_PI'] = 'yes'
        for client in ('claude-desktop', 'cursor'):
            with self.subTest(client=client):
                status, output = self.terminal([], '--client', client, '--skill')
                self.assertNotEqual(status, 0)
                self.assertIn('No selected app supports skill installation', output)
                self.assertNotIn('init', (self.root / 'calls').read_text().splitlines())

    def test_failed_connection_does_not_print_tokens_or_claim_success(self):
        self.guided_binary()
        config = self.root / 'locker/config.toml'
        config.parent.mkdir()
        config.write_text('existing locker\n')
        self.env['BLOB_TEST_CONNECT_FAIL'] = 'claude-code'
        status, output = self.terminal([], '--client', 'claude-code', '--skill')
        self.assertNotEqual(status, 0)
        self.assertNotIn('DO_NOT_ECHO', output)
        self.assertNotIn('Next: see it work', output)
        self.assertNotIn('Locker check passed', output)
        self.assertTrue(config.exists())

    def test_locker_check_failures_show_diagnostics_without_success(self):
        self.guided_binary()
        config = self.root / 'locker/config.toml'
        config.parent.mkdir()
        config.write_text('existing locker\n')
        for failure in ('write', 'read', 'mismatch'):
            with self.subTest(failure=failure):
                self.env['BLOB_TEST_NOTE_FAIL'] = failure
                status, output = self.terminal([], '--client', 'cursor', '--skill')
                self.assertNotEqual(status, 0, output)
                self.assertIn('The locker check did not pass', output)
                self.assertIn('doctor', output)
                self.assertIn(str(self.root / 'locker'), output)
                self.assertNotIn('Locker check passed', output)
                self.assertNotIn('Next: see it work', output)

    def test_partial_connection_guides_only_the_working_app(self):
        self.guided_binary()
        config = self.root / 'locker/config.toml'
        config.parent.mkdir()
        config.write_text('existing locker\n')
        self.env['BLOB_TEST_CONNECT_FAIL'] = 'claude-code'
        status, output = self.terminal([('Choose numbers', '2 5'), ('Install the Blob handoff skill', 'y')])
        self.assertNotEqual(status, 0, output)
        self.assertIn('Next: see it work in Cursor', output)
        self.assertNotIn('Next: see it work in Claude Code', output)
        self.assertNotIn('DO_NOT_ECHO', output)

    def test_repeat_setup_preserves_prior_notes_and_uses_selected_app(self):
        self.guided_binary()
        config = self.root / 'locker/config.toml'
        config.parent.mkdir()
        config.write_text('existing locker\n')
        notes = self.root / 'locker/notes/getting-started'
        previous = {}
        for client, title in [('claude-code', 'Claude Code'), ('codex', 'Codex'),
                              ('opencode', 'OpenCode'), ('cursor', 'Cursor'),
                              ('antigravity', 'Google Antigravity'), ('pi', 'Pi')]:
            status, output = self.terminal([], '--client', client, '--skill')
            self.assertEqual(status, 0, output)
            self.assertIn(f'Next: see it work in {title}', output)
            for name, content in previous.items():
                self.assertEqual((notes / name).read_bytes(), content)
            current = {p.name: p.read_bytes() for p in notes.iterdir()}
            self.assertEqual(len(current), len(previous) + 1)
            previous = current

    def test_pre_pi_release_keeps_cursor_working_and_refuses_pi_before_init(self):
        self.guided_binary()
        self.env['BLOB_TEST_PRE_PI'] = 'yes'
        status, output = self.terminal([('Choose numbers', '')])
        self.assertEqual(status, 0, output)
        self.assertNotIn('7  Pi', output)
        status, output = self.terminal([], '--client', 'pi')
        self.assertNotEqual(status, 0)
        self.assertIn('no Pi connector', output)
        self.assertNotIn('init', (self.root / 'calls').read_text().splitlines())
        status, output = self.terminal([
            ('Create a new local locker?', ''), ('Recovery word check:', 'fixture-word'),
        ], '--client', 'cursor')
        self.assertEqual(status, 0, output)
        calls = (self.root / 'calls').read_text().splitlines()
        self.assertIn('connect cursor', calls)
        self.assertNotIn('connect cursor --skill', calls)

    def test_older_release_does_not_offer_unsupported_antigravity(self):
        self.guided_binary()
        self.env['BLOB_TEST_OLD_RELEASE'] = 'yes'
        status, output = self.terminal([('Choose numbers', '')])
        self.assertEqual(status, 0, output)
        self.assertNotIn('6  Google Antigravity', output)
        status, output = self.terminal([], '--client', 'antigravity')
        self.assertNotEqual(status, 0)
        self.assertIn('requires Blob v0.1.2 or later', output)
        self.assertNotIn('init', (self.root / 'calls').read_text().splitlines())
        self.assertNotIn('connect antigravity --skill', (self.root / 'calls').read_text())

    def test_bootstrap_verifier_is_pinned_before_execution(self):
        bootstrap = self.fixture.assets / 'cosign-bootstrap'
        bootstrap.write_bytes((self.fixture.bin / 'cosign').read_bytes())
        digest = hashlib.sha256(bootstrap.read_bytes()).hexdigest()
        content = self.installer.read_text()
        import re
        content = re.sub(r'cosign_sha=[0-9a-f]{64}', 'cosign_sha=' + digest, content)
        self.installer = self.root / 'installer.sh'
        self.installer.write_text(content)
        self.fixture.command('cosign', 'import sys\nsys.exit(1)\n')
        result = self.run_setup('--no-setup', '--no-modify-path')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('cosign-', self.downloads.read_text())
        self.fixture.installed.write_bytes(b'previous installation')
        self.fixture.marker.unlink()
        bootstrap.write_bytes(b'#!/bin/sh\ntouch "$BLOB_TEST_EXECUTED"\n')
        result = self.run_setup('--no-setup', '--no-modify-path')
        self.fixture.assert_refused(result)
        self.assertIn('verifier checksum mismatch', result.stderr)

    def test_interrupted_script_does_not_install(self):
        truncated = self.installer.read_text().split('\nmain "$@"')[0]
        result = subprocess.run(['sh'], input=truncated, env=self.env, text=True, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.downloads.exists())
        self.assertEqual(self.fixture.installed.read_bytes(), b'previous installation')


if __name__ == '__main__':
    unittest.main()
