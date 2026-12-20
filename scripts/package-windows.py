"""Stage the native MSVC CLI, app-local runtime and ZIP checksum for release-manifest.py."""
import argparse
import hashlib
from pathlib import Path
from zipfile import ZipFile, ZIP_DEFLATED

from windows_runtime import find_runtime, runtime_notice

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--binary', type=Path, default=Path("target/release/blob.exe"))
args = parser.parse_args()
runtime = find_runtime()
archive = Path("dist/blob-x86_64-pc-windows-msvc.zip")
archive.parent.mkdir(exist_ok=True)
with ZipFile(archive, "w", compression=ZIP_DEFLATED) as output:
    output.write(args.binary, "blob.exe")
    output.write(runtime, "vcruntime140.dll")
    output.writestr("NOTICE", runtime_notice("ZIP"))
    for name in ("LICENSE", "README.md", "QUICKSTART.md", "SECURITY.md",
                 "spec/ACCEPTANCE.md", "spec/SIGNED-RELEASES.md", "skills/blob/SKILL.md"):
        output.write(name)
with archive.open("rb") as source:
    digest = hashlib.file_digest(source, "sha256").hexdigest()
archive.with_suffix(".zip.sha256").write_text(f"{digest}  {archive.name}\n", newline="\n")
