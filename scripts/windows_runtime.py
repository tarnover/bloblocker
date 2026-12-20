"""Select the Microsoft app-local runtime shared by the Windows ZIP and MSI."""
import os
from pathlib import Path
import re
import shutil
import subprocess


def find_runtime():
    # Developer shells select a specific toolset. Otherwise use the latest
    # installed Visual C++ toolset, as on GitHub's Windows runners.
    redist = os.environ.get('VCToolsRedistDir')
    if redist:
        versions = [Path(redist)]
    else:
        vswhere = Path(os.environ['ProgramFiles(x86)']) / 'Microsoft Visual Studio/Installer/vswhere.exe'
        installation = subprocess.check_output([
            str(vswhere), '-latest', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64',
            '-property', 'installationPath'], text=True).strip()
        if not installation:
            raise ValueError('Install the Visual C++ x64 build tools')
        versions = Path(installation).glob('VC/Redist/MSVC/*')
    runtimes = [dll for version in versions
                for dll in version.glob('x64/Microsoft.VC*.CRT/vcruntime140.dll') if dll.is_file()]
    if not runtimes:
        raise ValueError('Install the Visual C++ x64 redistributable build components')
    runtime = max(runtimes, key=lambda p: tuple(map(int, re.findall(r'\d+', p.parents[2].name))))
    # Check the PE machine type as well as the signature. Microsoft also signs
    # the x86 and ARM64 versions of this DLL.
    with runtime.open('rb') as stream:
        stream.seek(0x3c)
        stream.seek(int.from_bytes(stream.read(4), 'little'))
        if stream.read(6) != b'PE\0\0\x64\x86':
            raise ValueError('Expected an x64 Visual C++ runtime')
    quoted_runtime = str(runtime).replace("'", "''")
    subprocess.run([shutil.which('pwsh.exe') or 'powershell.exe', '-NoProfile', '-NonInteractive', '-Command',
                    f"$s = Get-AuthenticodeSignature -LiteralPath '{quoted_runtime}'; "
                    "if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') { exit 1 }"], check=True)
    return runtime


def runtime_notice(package):
    notice = Path(__file__).resolve().parent.parent / 'NOTICE'
    return (notice.read_text(encoding='utf8') +
            f'\nWindows {package} includes Microsoft Visual C++ runtime components.\n'
            'Copyright Microsoft Corporation. All rights reserved.\n')
