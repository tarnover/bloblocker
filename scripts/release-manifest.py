#!/usr/bin/env python3
"""Check a complete GitHub release and write the manifest Cosign will sign."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil

TARGETS = ('x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu',
           'x86_64-apple-darwin', 'aarch64-apple-darwin', 'x86_64-pc-windows-msvc')
ROOT = Path(__file__).resolve().parent.parent
MSI_NAME = 'blob-x86_64-pc-windows-msvc.msi'


def archive_name(target):
    extension = 'zip' if target.endswith('-windows-msvc') else 'tar.gz'
    return f'blob-{target}.{extension}'


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def prepare(directory, version, commit, workflow_ref, run_url):
    if not re.fullmatch(r'v?\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?', version):
        raise ValueError('Expected a semantic version')
    if not re.fullmatch(r'[0-9a-f]{40}', commit):
        raise ValueError('Expected a full source commit')
    expected = set()
    for name in [*(archive_name(target) for target in TARGETS), MSI_NAME]:
        archive = directory / name
        sidecar = directory / (name + '.sha256')
        if not archive.is_file() or not sidecar.is_file():
            raise ValueError(f'Missing archive or checksum: {name}')
        if sidecar.read_text().split() != [digest(archive), name]:
            raise ValueError(f'Checksum mismatch: {name}')
        expected.update((name, sidecar.name))
    wheels = list(directory.glob('blob_locker-*.whl'))
    package_version = version.removeprefix('v').split('-', 1)[0]
    if any(not w.name.startswith(f'blob_locker-{package_version}-') for w in wheels):
        raise ValueError('Wheel version does not match the release')
    platforms = ('manylinux_2_28_x86_64', 'manylinux_2_28_aarch64', 'universal2', 'win_amd64')
    if len(wheels) != len(platforms) or any(sum(p in w.name for w in wheels) != 1 for p in platforms):
        raise ValueError('Expected exactly one wheel for each Linux architecture, macOS universal2, and Windows x64')
    expected.update(w.name for w in wheels)
    if any(p.is_symlink() or not p.is_file() or p.name not in expected for p in directory.iterdir()):
        raise ValueError('Unexpected file, directory, or symlink in release artifacts')
    installer = (ROOT / 'scripts/install-github-release.sh').read_text()
    tag = 'v' + version.removeprefix('v')
    installer, defaults = re.subn(r'^  version=v[^\n]+$', '  version=' + tag, installer, flags=re.M)
    installer, help_text = re.subn(r'(Release to install \(default: )v[^)]+', r'\g<1>' + tag, installer)
    if defaults != 1 or help_text != 1:
        raise ValueError('Cannot pin the release installer version')
    (directory / 'install-github-release.sh').write_text(installer)
    shutil.copyfile(ROOT / 'scripts/verify-release.sh', directory / 'verify-release.sh')
    (directory / 'release.json').write_text(json.dumps({
        'version': version, 'commit': commit, 'workflow_ref': workflow_ref,
        'run_url': run_url, 'cli_targets': TARGETS,
    }, indent=2) + '\n')
    files = sorted(directory.iterdir())
    (directory / 'SHA256SUMS').write_text(''.join(f'{digest(p)}  {p.name}\n' for p in files))
    print(f'Prepared {len(files)} release assets and SHA256SUMS')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--directory', type=Path, required=True)
    parser.add_argument('--version', required=True)
    parser.add_argument('--commit', required=True)
    parser.add_argument('--workflow-ref', required=True)
    parser.add_argument('--run-url', required=True)
    args = parser.parse_args()
    try:
        prepare(args.directory, args.version, args.commit, args.workflow_ref, args.run_url)
    except (ValueError, OSError) as error:
        parser.exit(1, str(error) + '\n')
