# Windows MSI

Build on Windows x64 with Python 3.12 and WiX 3.14.1 (`WIX` points to its install
directory) and MSVC x64 build tools. GitHub's Windows runner supplies both.
After building `blob.exe`:

```powershell
python scripts/package-msi.py
```

The MSI installs per user, uses HKCU component keys, and retains lockers,
credentials, client configurations and untracked files during upgrades/removal.
Guided setup runs only when requested after installation or from Start.
The signed MSVC `vcruntime140.dll` is bundled app-locally; no global runtime or
administrator installation is required. Windows 11 supplies the Universal CRT.

Keep the UpgradeCode and component GUIDs stable. MSI compares three numeric
version fields: `X.Y.Z-rc.N` maps to `X.Y.(Z*100+N)` and stable to `X.Y.(Z*100+99)`.
The product name and CLI show the release version. Only `rc.1` through `rc.98` are
supported; version checks reject unsupported tags before release builds.

On a **disposable Windows user profile**:

```powershell
python -m pip install pywinpty==3.1.2
python scripts/test-msi.py --binary target/release/blob.exe --allow-install
```

CI checks install, guided setup, upgrade, repair, downgrade rejection and
uninstall against native Credential Manager data. Release builds run the same
checks before adding the MSI and checksum to the Cosign-signed manifest.
