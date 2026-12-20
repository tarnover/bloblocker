#!/usr/bin/env python3
"""Build the per-user Windows x64 MSI with the runner's WiX 3.14.1 toolset."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile
import tomllib
import uuid

ROOT = Path(__file__).resolve().parent.parent
MSI_NAME = 'blob-x86_64-pc-windows-msvc.msi'
PRODUCT_NAMESPACE = uuid.UUID('c33e2e49-db88-4e97-b2d0-36b52677bd70')
POWERSHELL = shutil.which('pwsh.exe') or 'powershell.exe'


def product_version(version):
    # MSI compares only three numeric fields. Reserve 1..98 for rc builds and
    # 99 for stable, so rc -> stable upgrades work without allowing downgrades.
    match = re.fullmatch(r'v?(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?', version)
    if not match:
        raise ValueError('MSI version must be X.Y.Z or X.Y.Z-rc.N')
    major, minor, patch = map(int, match.group(1, 2, 3))
    release = int(match[4]) if match[4] else 99
    if major > 255 or minor > 255 or patch > 654 or not 1 <= release <= 99 or (match[4] and release == 99):
        raise ValueError('MSI supports major/minor <= 255, patch <= 654, and rc.1 through rc.98')
    return f'{major}.{minor}.{patch * 100 + release}'


def build(binary, version, output):
    numeric_version = product_version(version)
    if os.name != 'nt':
        raise ValueError('Build the MSI on Windows with WiX 3.14.1')
    binary, output = binary.resolve(), output.resolve()
    if not binary.is_file():
        raise ValueError(f'Missing CLI binary: {binary}')
    wix = Path(os.environ.get('WIX', r'C:\Program Files (x86)\WiX Toolset v3.14')) / 'bin'
    for name in ('candle.exe', 'light.exe'):
        banner = subprocess.check_output([str(wix / name), '-?'], text=True)
        if '3.14.1.' not in banner:
            raise ValueError('Expected WiX 3.14.1; set WIX to its installation directory')
    vswhere = Path(os.environ['ProgramFiles(x86)']) / 'Microsoft Visual Studio/Installer/vswhere.exe'
    visual_studio = Path(subprocess.check_output([
        str(vswhere), '-latest', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64',
        '-property', 'installationPath'], text=True).strip())
    runtimes = list(visual_studio.glob('VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT/vcruntime140.dll'))
    if not runtimes:
        raise ValueError('Install the Visual C++ x64 redistributable build components')
    runtime = max(runtimes, key=lambda p: tuple(map(int, re.findall(r'\d+', p.parents[2].name))))
    # Redistribute only Microsoft's signed application-local runtime from MSVC.
    quoted_runtime = str(runtime).replace("'", "''")
    subprocess.run([POWERSHELL, '-NoProfile', '-NonInteractive', '-Command',
                    f"$s = Get-AuthenticodeSignature -LiteralPath '{quoted_runtime}'; "
                    "if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') { exit 1 }"], check=True)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='blob-msi-') as directory:
        stage = Path(directory)
        png = (ROOT / 'site/images/icon-32.png').read_bytes()
        # ICO can wrap the existing PNG directly, without resizing the logo.
        (stage / 'blob.ico').write_bytes(struct.pack('<HHHBBBBHHII', 0, 1, 1, 32, 32, 0, 0, 1, 32, len(png), 22) + png)
        license_text = (ROOT / 'LICENSE').read_text().replace('\\', '\\\\').replace('{', '\\{').replace('}', '\\}')
        (stage / 'license.rtf').write_text('{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Segoe UI;}}\\f0\\fs18\n' + license_text.replace('\n', '\\par\n') + '}', encoding='ascii')
        (stage / 'NOTICE').write_text((ROOT / 'NOTICE').read_text() +
                                    '\nWindows MSI includes Microsoft Visual C++ runtime components.\n'
                                    'Copyright Microsoft Corporation. All rights reserved.\n', encoding='utf8')
        setup = stage / 'blob-setup.cmd'
        setup.write_text((ROOT / 'packaging/windows/blob-setup.cmd').read_text(), encoding='ascii', newline='\r\n')
        definitions = {
            'ProductCode': str(uuid.uuid5(PRODUCT_NAMESPACE, numeric_version)).upper(),
            'ProductVersion': numeric_version, 'ReleaseVersion': version.removeprefix('v'),
            'Root': str(ROOT), 'Binary': str(binary), 'Stage': str(stage), 'Setup': str(setup), 'Runtime': str(runtime),
        }
        obj = stage / 'blob.wixobj'
        subprocess.run([str(wix / 'candle.exe'), '-nologo', '-wx', '-arch', 'x64',
                        *[f'-d{key}={value}' for key, value in definitions.items()],
                        '-out', str(obj), str(ROOT / 'packaging/windows/blob.wxs')], check=True)
        # ICE91 warns about per-user paths in per-machine installs. This package
        # explicitly rejects ALLUSERS; keep every other MSI validation enabled.
        subprocess.run([str(wix / 'light.exe'), '-nologo', '-wx', '-sice:ICE91', '-ext', 'WixUIExtension',
                        '-ext', 'WixUtilExtension', '-spdb', '-out', str(output), str(obj)], check=True)
    with output.open('rb') as stream:
        digest = hashlib.file_digest(stream, 'sha256').hexdigest()
    output.with_name(output.name + '.sha256').write_text(f'{digest}  {output.name}\n', newline='\n')
    print(f'MSI ready: {output}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=ROOT / 'target/release/blob.exe')
    parser.add_argument('--version', default=tomllib.loads((ROOT / 'Cargo.toml').read_text())['workspace']['package']['version'])
    parser.add_argument('--output', type=Path, default=ROOT / 'dist' / MSI_NAME)
    parser.add_argument('--check-version', action='store_true', help='Validate the MSI version without building')
    args = parser.parse_args()
    try:
        if args.check_version:
            print(product_version(args.version))
        else:
            build(args.binary, args.version, args.output)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, str(error) + '\n')
