# Signed GitHub releases

Releases include Linux/macOS CLI archives, Windows x64 installers and ZIPs, and
Python wheels. Windows wheels contain the SDK client only. Cosign signs the
checksum manifest through GitHub Actions and Sigstore.

| Platform | Release builds | Recommended installation |
|---|---|---|
| Linux | x86_64 and ARM64, glibc 2.28+ | [Shell installer](#install-a-published-signed-cli) |
| macOS | Apple Silicon and Intel | [Shell installer](#install-a-published-signed-cli) |
| Windows 11 | x64 | [MSI](#windows-11-x64) |

## Windows 11 x64

Use the MSI included in v0.1.1 and later. It installs for your Windows user,
bundles the Visual C++ runtime, adds `blob` to PATH, and adds **Set up Blob** to the Start menu.
Setup creates your locker, connects apps, and shows a working save/read example.

Use PowerShell with [Cosign 3+](https://docs.sigstore.dev/cosign/system_config/installation/)
on PATH. These commands verify the release and open its MSI, or install the ZIP
for older releases. For upgrades, first run `blob daemon stop` and close MCP sessions.

```powershell
$ErrorActionPreference = 'Stop'
$tag = Read-Host 'Release tag (including v)'
if ($tag -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$') { throw 'Invalid tag' }
$base = "https://github.com/tarnover/bloblocker/releases/download/$tag"
$stage = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))
foreach ($name in 'SHA256SUMS','SHA256SUMS.sigstore.json') {
    Invoke-WebRequest "$base/$name" -OutFile (Join-Path $stage.FullName $name)
}
$manifest = Join-Path $stage.FullName 'SHA256SUMS'
$identity = "https://github.com/tarnover/bloblocker/.github/workflows/release.yml@refs/tags/$tag"
cosign verify-blob --bundle "$manifest.sigstore.json" --certificate-identity $identity --certificate-oidc-issuer https://token.actions.githubusercontent.com $manifest
if ($LASTEXITCODE -ne 0) { throw 'Manifest verification failed' }
$asset = 'blob-x86_64-pc-windows-msvc.msi'
if (-not (Select-String -LiteralPath $manifest -SimpleMatch "  $asset")) {
    $asset = 'blob-x86_64-pc-windows-msvc.zip'
}
$archive = Join-Path $stage.FullName $asset
Invoke-WebRequest "$base/$asset" -OutFile $archive
$lines = @(Get-Content $manifest | Where-Object { $_.EndsWith("  $asset") })
if ($lines.Count -ne 1 -or $lines[0] -ne "$((Get-FileHash $archive -Algorithm SHA256).Hash)  $asset") { throw 'Artifact checksum failed' }
if ($asset.EndsWith('.msi')) {
    $installed = Start-Process msiexec.exe -ArgumentList "/i `"$archive`"" -Wait -PassThru
    if ($installed.ExitCode -notin 0,3010) { throw "Installer exited with $($installed.ExitCode)" }
} else {
    $bin = Join-Path $env:LOCALAPPDATA 'Programs\Blob'
    Expand-Archive -LiteralPath $archive -DestinationPath $bin -Force
    $env:Path = "$bin;$env:Path"
    blob --version
}
```

**MSI:** select **Open Blob setup** when installation finishes, or open **Set up Blob**
from Start. Open a new terminal to use `blob`. The install directory is
`%LOCALAPPDATA%\Programs\blob.locker`. Cosign verification is provided; Windows
publisher signing (Authenticode) is not yet configured.

**ZIP:** releases through v0.1.2 require the
[Microsoft Visual C++ x64 Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist?view=msvc-170)
to be installed separately. Prefer the MSI on a clean machine. ZIPs from v0.2.0 onward
include `vcruntime140.dll`. Extract the whole archive and keep the DLL beside
`blob.exe`. Add the directory to your user PATH, then run `blob init` once and
[connect your apps](../QUICKSTART.md#connect-more-apps). If switching to MSI, reconnect
your apps so they use the new executable path; remove the old ZIP directory from PATH.

Store your recovery phrase offline. Credential Manager stores the master
and admin credentials for this user on this computer. If unavailable, enter
a passphrase. On Windows setting a nonempty `BLOB_PASSPHRASE` at initialization
explicitly selects passphrase mode. Keep secrets out of shell history.

Clients start the daemon on demand. For the default locker, optional
`blob daemon install` registers a quoted command under the current user's
Run key. Use this only for a locker that can unlock unattended.

To remove the MSI, stop the daemon, close MCP sessions, then use **Settings → Apps → blob.locker → Uninstall**.
Your locker, credentials and client configurations stay in place for reinstallation.

For a full disconnect, revoke each client token with `blob token revoke NAME`
and remove only Blob's entries from the corresponding client configs. Quit
MCP sessions. To remove the ZIP installation, run:

```powershell
blob daemon stop
Remove-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name BlobLocker -ErrorAction SilentlyContinue
Remove-Item -LiteralPath (Join-Path $env:LOCALAPPDATA 'Programs\Blob\blob.exe')
```

If the ZIP included `vcruntime140.dll`, remove that copy from the same directory.
Remove the PATH entry if added. Keep the locker (default `$HOME\.blob`),
its Credential Manager entries and any external storage. Upgrading or
removing the executable leaves them intact.

## Install a published signed CLI

On Linux or macOS, the installer selects the archive for your architecture:

```sh
curl -fsSL https://blob.locker/install.sh | sh
```

Setup verifies the exact release workflow identity and archive hash before
installing to `~/.local/bin`. It uses Cosign 3+ if available; otherwise it
downloads a pinned verifier, checks its embedded SHA-256 digest and removes it
after installation. No separate dependencies to install on macOS.

The hosted script is trusted through HTTPS. You can also run
`sh scripts/install-github-release.sh` from a trusted checkout. Use `--no-setup` for
installation only and `--no-modify-path` to leave shell files unchanged.
Use `--client CLIENT` to select apps. Setup offers optional handoff skills;
`--skill` or `--no-skill` selects that choice ahead of time.
See [all installer options](../QUICKSTART.md#install-options).
For upgrades, restart the daemon and clients when idle; keep the existing locker.

## Verify a downloaded artifact

Download an artifact, `SHA256SUMS` and `SHA256SUMS.sigstore.json` from the same
[release](https://github.com/tarnover/bloblocker/releases), keeping them together.
With [Cosign 3+](https://docs.sigstore.dev/cosign/system_config/installation/),
run the verifier from a trusted checkout:

```sh
sh scripts/verify-release.sh v0.2.1 downloads/blob-x86_64-unknown-linux-gnu.tar.gz
```

The verifier authenticates the manifest and checks the artifact hash. A checksum
alone does not authenticate a release. For manual manifest verification:

```sh
version=v0.2.1
cosign verify-blob --bundle SHA256SUMS.sigstore.json \
  --certificate-identity "https://github.com/tarnover/bloblocker/.github/workflows/release.yml@refs/tags/$version" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com SHA256SUMS
```

Then check the artifact's checksum against that manifest. Keep the exact tag
identity and transparency-log checks. For offline installation after verification,
place the archive's matching `.sha256` sidecar beside it and run
`sh scripts/install.sh /path/to/blob-TARGET.tar.gz`.

## Run the workflow

To validate a build without publishing:

```sh
gh workflow run release.yml --repo tarnover/bloblocker --ref main
```

To prepare a release, push a new `vMAJOR.MINOR.PATCH` tag (optionally `-rc.N`). Its base
version must match `Cargo.toml` and `pyproject.toml`, and its commit must be in
`main` history. The workflow tests native CLI archives, wheels, ARM macOS SDK
integration, Windows MSI lifecycle and formal checks, then signs and creates a draft. Review the draft
before publishing. Never move a published tag.

`release.json` records the source commit and workflow. Manual builds use the
`@refs/heads/main` identity; tagged builds use `@refs/tags/VERSION`. This workflow
does not publish to PyPI/crates.io or provide Apple notarization.

## Validation

Before tagging, complete the [release documentation review](../AGENTS.md#before-every-release)
against the version being published, including the README, agent guide and bundled skill.

```sh
python3 scripts/test-signed-release.py
python3 scripts/test-setup.py
shellcheck scripts/install-github-release.sh scripts/verify-release.sh
actionlint .github/workflows/release.yml .github/workflows/setup.yml
```

See the [verification record](VERIFICATION.md#published-release)
for published artifact checks.
