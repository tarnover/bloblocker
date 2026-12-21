#!/usr/bin/env python3
"""Release completeness and fail-closed installation checks (Cosign/HTTP are mocked)."""
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('release_manifest', ROOT / 'scripts/release-manifest.py')
manifest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(manifest)
TAG = 'v0.2.1'
spec = importlib.util.spec_from_file_location('package_msi', ROOT / 'scripts/package-msi.py')
msi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(msi)


class MsiVersionTests(unittest.TestCase):
    def test_release_order_matches_msi_three_field_comparison(self):
        versions = ['0.0.1', '0.1.0-rc.1', '0.1.0-rc.2', '0.1.0-rc.98',
                    '0.1.0', '0.1.1-rc.1', '0.1.1', '0.2.0', '1.0.0']
        encoded = [tuple(map(int, msi.product_version(v).split('.'))) for v in versions]
        self.assertEqual(encoded, sorted(set(encoded)))
        self.assertEqual(msi.product_version('v0.1.0'), msi.product_version('0.1.0'))

    def test_msi_limits_and_unsupported_tags_fail_early(self):
        self.assertEqual(msi.product_version('255.255.654'), '255.255.65499')
        for version in ['256.0.0', '0.256.0', '0.0.655', '0.1.0-rc.0',
                        '0.1.0-rc.99', '0.1.0-beta.1', '0.1', '0.1.0+build']:
            with self.subTest(version=version), self.assertRaises(ValueError):
                msi.product_version(version)


class ManifestTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='blob-manifest-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for name in [*(manifest.archive_name(target) for target in manifest.TARGETS), manifest.MSI_NAME]:
            archive = self.root / name
            archive.write_bytes(b'release fixture')
            archive.with_name(archive.name + '.sha256').write_text(manifest.digest(archive) + '  ' + archive.name + '\n')
        for target in ('manylinux_2_28_x86_64', 'manylinux_2_28_aarch64', 'macosx_11_0_universal2', 'win_amd64'):
            (self.root / f'blob_locker-{TAG[1:]}-cp39-abi3-{target}.whl').write_bytes(b'wheel fixture')

    def prepare(self):
        manifest.prepare(self.root, TAG, 'a' * 40,
                         'tarnover/bloblocker/.github/workflows/release.yml@refs/tags/' + TAG,
                         'https://github.com/tarnover/bloblocker/actions/runs/1')

    def test_complete_manifest_binds_every_payload(self):
        self.prepare()
        lines = [line.split() for line in (self.root / 'SHA256SUMS').read_text().splitlines()]
        self.assertEqual(len(lines), 19)
        for digest, name in lines:
            self.assertEqual(digest, manifest.digest(self.root / name))
        self.assertIn('install-github-release.sh', [line[1] for line in lines])
        self.assertIn('release.json', [line[1] for line in lines])
        self.assertIn(msi.MSI_NAME, [line[1] for line in lines])

    def test_missing_msi_is_rejected(self):
        (self.root / msi.MSI_NAME).unlink()
        with self.assertRaisesRegex(ValueError, 'Missing archive'):
            self.prepare()

    def test_release_installer_uses_its_own_version(self):
        for wheel in self.root.glob('*.whl'):
            wheel.rename(wheel.with_name(wheel.name.replace(f'-{TAG[1:]}-', '-2.3.4-')))
        manifest.prepare(self.root, 'v2.3.4', 'a' * 40,
                         'tarnover/bloblocker/.github/workflows/release.yml@refs/tags/v2.3.4',
                         'https://github.com/tarnover/bloblocker/actions/runs/1')
        installer = self.root / 'install-github-release.sh'
        self.assertIn('\n  version=v2.3.4\n', installer.read_text())
        help_result = subprocess.run(['sh', str(installer), '--help'],
                                     check=True, capture_output=True, text=True)
        self.assertIn('default: v2.3.4', help_result.stdout)

    def test_modified_msi_is_rejected(self):
        (self.root / msi.MSI_NAME).write_bytes(b'changed')
        with self.assertRaisesRegex(ValueError, 'Checksum mismatch'):
            self.prepare()

    def test_missing_windows_zip_is_rejected(self):
        (self.root / 'blob-x86_64-pc-windows-msvc.zip').unlink()
        with self.assertRaisesRegex(ValueError, 'Missing archive'):
            self.prepare()

    def test_incomplete_release_is_rejected(self):
        next(self.root.glob('*.whl')).unlink()
        with self.assertRaisesRegex(ValueError, 'wheel'):
            self.prepare()

    def test_mismatched_archive_is_rejected(self):
        next(self.root.glob('*.tar.gz')).write_bytes(b'changed')
        with self.assertRaisesRegex(ValueError, 'Checksum mismatch'):
            self.prepare()

    def test_unexpected_file_is_rejected(self):
        (self.root / 'unexpected').write_text('extra')
        with self.assertRaisesRegex(ValueError, 'Unexpected'):
            self.prepare()

    def test_wrong_wheel_version_is_rejected(self):
        wheel = next(self.root.glob('*.whl'))
        wheel.rename(wheel.with_name(wheel.name.replace(f'-{TAG[1:]}-', '-9.0.0-')))
        with self.assertRaisesRegex(ValueError, 'Wheel version'):
            self.prepare()


class SignedInstallerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='blob-signed-test-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.assets = self.root / 'assets'
        self.assets.mkdir()
        self.bin = self.root / 'commands'
        self.bin.mkdir()
        self.prefix = self.root / 'prefix'
        self.installed = self.prefix / 'bin/blob'
        self.installed.parent.mkdir(parents=True)
        self.installed.write_bytes(b'previous installation')
        self.marker = self.root / 'executed'
        arch = {'x86_64': 'x86_64', 'amd64': 'x86_64', 'aarch64': 'aarch64', 'arm64': 'aarch64'}[platform.machine().lower()]
        target = arch + ('-apple-darwin' if platform.system() == 'Darwin' else '-unknown-linux-gnu')
        self.archive = self.assets / f'blob-{target}.tar.gz'
        binary = b'#!/bin/sh\nprintf executed > "$BLOB_TEST_EXECUTED"\nprintf "blob test\\n"\n'
        with tarfile.open(self.archive, 'w:gz') as archive:
            info = tarfile.TarInfo(f'blob-{target}/blob')
            info.size = len(binary)
            info.mode = 0o755
            archive.addfile(info, io.BytesIO(binary))
        shutil.copyfile(ROOT / 'scripts/verify-release.sh', self.assets / 'verify-release.sh')
        (self.assets / 'SHA256SUMS').write_text(''.join(
            f'{manifest.digest(p)}  {p.name}\n' for p in (self.archive, self.assets / 'verify-release.sh')))
        (self.assets / 'SHA256SUMS.sigstore.json').write_text('mocked Cosign bundle')
        self.command('curl', '''import os, pathlib, shutil, sys, urllib.parse
args = sys.argv[1:]
url = next(a for a in args if a.startswith('https://'))
assert url.startswith('https://github.com/tarnover/bloblocker/releases/download/')
assert args[args.index('--proto')+1] == '=https'
assert args[args.index('--proto-redir')+1] == '=https'
source = pathlib.Path(os.environ['BLOB_TEST_ASSETS']) / pathlib.PurePosixPath(urllib.parse.urlsplit(url).path).name
shutil.copyfile(source, args[args.index('--output')+1])
''')
        self.command('cosign', '''import os, pathlib, sys
args = sys.argv[1:]
if args == ['version', '--json']:
    print('{"gitVersion":"v3.1.5"}'); sys.exit(0)
assert args[0] == 'verify-blob'
assert args[args.index('--certificate-oidc-issuer')+1] == 'https://token.actions.githubusercontent.com'
identity = args[args.index('--certificate-identity')+1]
if identity != 'https://github.com/tarnover/bloblocker/.github/workflows/release.yml@refs/tags/' + os.environ['BLOB_TEST_EXPECTED_TAG']: sys.exit(2)
assert pathlib.Path(args[args.index('--bundle')+1]).is_file()
assert not any(arg in args for arg in ('--insecure-ignore-tlog', '--insecure-ignore-sct', '--key'))
sys.exit(1 if os.environ.get('BLOB_TEST_REJECT_SIGNATURE') else 0)
''')
        self.env = {**os.environ, 'PATH': str(self.bin) + os.pathsep + os.environ['PATH'],
                    'BLOB_TEST_ASSETS': str(self.assets), 'BLOB_TEST_EXECUTED': str(self.marker),
                    'BLOB_TEST_EXPECTED_TAG': TAG}

    def command(self, name, code):
        path = self.bin / name
        path.write_text('#!/usr/bin/env python3\n' + code)
        path.chmod(0o755)

    def install(self, version=TAG):
        return subprocess.run(['sh', str(ROOT / 'scripts/install-github-release.sh'), version, str(self.prefix)],
                              env=self.env, capture_output=True, text=True, timeout=20)

    def assert_refused(self, result):
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.installed.read_bytes(), b'previous installation')
        self.assertFalse(self.marker.exists())

    def test_authenticated_install(self):
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.marker.exists())
        self.assertIn(b'blob test', self.installed.read_bytes())
        self.assertFalse(list(self.installed.parent.glob('.blob-install.*')))

    def test_invalid_signature_never_executes_downloads(self):
        self.env['BLOB_TEST_REJECT_SIGNATURE'] = '1'
        self.assert_refused(self.install())

    def test_wrong_release_identity_is_rejected(self):
        self.assert_refused(self.install('v9.0.0'))

    def test_no_downloaded_verifier_script_is_needed(self):
        (self.assets / 'verify-release.sh').unlink()
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.marker.exists())

    def test_modified_archive_never_executes(self):
        self.archive.write_bytes(b'tampered archive')
        self.assert_refused(self.install())

    def test_duplicate_manifest_entry_is_rejected(self):
        sums = self.assets / 'SHA256SUMS'
        sums.write_text(sums.read_text() + sums.read_text().splitlines()[0] + '\n')
        self.assert_refused(self.install())

    def test_missing_manifest_entry_is_rejected(self):
        sums = self.assets / 'SHA256SUMS'
        sums.write_text(''.join(line + '\n' for line in sums.read_text().splitlines() if self.archive.name not in line))
        self.assert_refused(self.install())


if __name__ == '__main__':
    unittest.main()
