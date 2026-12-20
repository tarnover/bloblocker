"""Stage the native MSVC CLI and its checksum for release-manifest.py."""
import hashlib
from pathlib import Path
from zipfile import ZipFile, ZIP_DEFLATED

archive = Path("dist/blob-x86_64-pc-windows-msvc.zip")
archive.parent.mkdir(exist_ok=True)
with ZipFile(archive, "w", compression=ZIP_DEFLATED) as output:
    output.write("target/release/blob.exe", "blob.exe")
    for name in ("LICENSE", "NOTICE", "README.md", "QUICKSTART.md", "SECURITY.md",
                 "spec/ACCEPTANCE.md", "spec/SIGNED-RELEASES.md", "skills/blob/SKILL.md"):
        output.write(name)
with archive.open("rb") as source:
    digest = hashlib.file_digest(source, "sha256").hexdigest()
archive.with_suffix(".zip.sha256").write_text(f"{digest}  {archive.name}\n", newline="\n")
