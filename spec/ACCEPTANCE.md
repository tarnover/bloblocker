# Release acceptance

Record results in [verification](VERIFICATION.md). Test packaged binaries on each
native platform; automated runs do not substitute for human trials.

## Windows 11 x64

Follow the [PowerShell installation guide](SIGNED-RELEASES.md#windows-11-x64).
Use a dedicated local NTFS directory. UNC, device paths, alternate data
streams and junction traversal are outside the supported storage boundary.
For a source build run the following with Python 3.12, Git, MSVC and Node on PATH.

```powershell
$env:CARGO_BUILD_JOBS = '1'
$env:PYTHONUTF8 = '1'
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --release -p blob-cli
python scripts/package-windows.py
$stage = Join-Path $env:TEMP ([guid]::NewGuid().ToString())
Expand-Archive dist/blob-x86_64-pc-windows-msvc.zip $stage
$env:BLOB_BINARY = Join-Path $stage 'blob.exe'
python -m pip install pywinpty==3.1.2 maturin pytest
npm install -g @modelcontextprotocol/inspector@2.19.0
python demo/windows.py
python demo/e2e.py --windows-zip
python demo/worktrees.py
python demo/inspector.py
maturin build --locked --out wheels
python -m pip install (Get-ChildItem wheels/*.whl).FullName
python -m pytest python/tests -q
```

The Windows fixture uses random locker IDs and removes its own credentials.
For the interactive trial, install startup for a disposable default locker,
sign out and in, check daemon status and resume the saved checkpoint.
Verify access denial from another standard account. Stop the daemon,
remove the Run entry and repeat the handoff after upgrading.

### Local trial on 2026-12-19

Windows 11 x64 build 26200.8875, AMD Ryzen AI 9 HX 370, local NTFS.
Source `a8fcc82da568066f98245ae2fa3b58028c94af6e`, Rust 1.100.1 MSVC,
release blob.exe SHA-256
`2c18328b79489cb0ab53f821225717d792f4f2559d9bcc04a226f3f1f8efffae`.
The locally packaged ZIP ran from a path with spaces and Unicode. Both
local S3 servers passed native backend conformance and CLI/MCP acceptance.

- 84 Rust tests passed, two ignored by default. Clippy passed. NTFS conformance,
  four processes reaching 800, long names, case conflicts and held-open
  replacement failure passed. A killed test daemon recovered a complete version.
- Machine-local Credential Manager persistence, parallel starts, passphrase,
  fresh recovery, two homes and a separate sandbox account denied access to
  the pipe, admin token, database and audit log passed. A fragmented request
  worked after a malformed client disconnected.
- CLI, five MCP tools, pinned handoffs, conflicts, token revocation, canary scans,
  Git worktrees, disposable client registrations, Inspector and both installed
  Python 3.12 wheel tests passed. Windows terminal checks used ConPTY for phrase
  confirmation and redirected output for the recovery box.
- [Storage verification](../formal/conditional-write/VERIFY.md) records both
  S3 servers and the negative controls. No power-loss simulation was performed.
  The live desktop session was retained. Sign-out and back in on a clean host
  remained release checks; signed-download results follow.

### Signed rc.3 trial on 2026-12-20 UTC

On the same Windows build and hardware, an unelevated install with no previous
default locker or startup entry passed signature/digest verification, CLI/MCP,
worktrees, Inspector, Python wheel, Credential Manager persistence, upgrade and
uninstall/reinstall. The source was `290a3c4`; executable SHA-256:
`caac80301c70703acc964b5b9807a461be0602fdc70b5211b28a69fc0e87dfac`.

After restart and sign-in on build 26300.10251, automatic startup, credential
persistence and scoped checkpoint recovery passed. Three status checks returned
`running` before any on-demand call. Startup removal and reinstall also passed.
An initial false `stopped` result came from empty environment overrides in the
test harness; removing them resolved it. The earlier missing startup entry remains
recorded in the issue. Fresh-VM coverage is unverified.
[Results and follow-up](https://github.com/tarnover/bloblocker/issues/10#issuecomment-7881406168).

## Native platform checks

Verify the release using the [signing guide](SIGNED-RELEASES.md), then run from a checkout:

```sh
scripts/install.sh dist/blob-TARGET.tar.gz /tmp/blob-acceptance
export BLOB_BINARY=/tmp/blob-acceptance/bin/blob
python3 demo/e2e.py
python3 demo/worktrees.py
python3 -m venv /tmp/blob-sdk-acceptance
/tmp/blob-sdk-acceptance/bin/pip install dist/MATCHING_WHEEL.whl pytest
/tmp/blob-sdk-acceptance/bin/python -m pytest -q python/tests
python3 demo/clients.py
```

Client checks require installed Claude Code and Codex CLIs. Set
`BLOB_OPENCODE_BINARY` to also check OpenCode 1.x. These use temporary registrations
without invoking models. For MCP Inspector, use a supported Node version:

```sh
npm install -g @modelcontextprotocol/inspector@2.19.0
python3 demo/inspector.py
```

### Native key storage

Run `sh scripts/test-keyring.sh` with the same `BLOB_BINARY`. Linux requires GNOME
Keyring and D-Bus; macOS requires a disposable account with an unlocked login
keychain. The script checks key storage, restart, recovery and cleanup. Record
OS, CPU, binary SHA-256 and result.

### Signed macOS rc.3 trial

Apple M2, macOS 27.2.1, APFS: signed rc.2-to-rc.3 migration passed three
consecutive runs, preserving payload bytes and pinned checkpoint revisions.
Startup argument checks, CLI/MCP, worktrees, file handling and interactive
passphrase unlock passed. The source was `290a3c4`; executable SHA-256:
`1ab8dd7f0fe884b725bd7942e64a3792f7a2abc1bdfa82a4503e2b74d171f1c0`.

Native Keychain initialization, restart, recovery and test-credential cleanup
passed. The default and two custom LaunchAgents passed loading, updates and
removal. After a real sign-out/sign-in, all three daemons were running before
on-demand calls; separate read-only clients resumed each pinned checkpoint.
[Final results](https://github.com/tarnover/bloblocker/issues/13#issuecomment-7882393560).

### S3-compatible storage

With Go installed, run MinIO conformance locally:

```sh
go install github.com/minio/minio@v0.0.0-20260212201848-7aac2a2c5b7c
BLOB_TEST_S3_BINARY="$(go env GOPATH)/bin/minio" bash scripts/test-s3.sh
```

The default container backend is RustFS 1.0.7. Live provider tests must use
disposable data and include conditional writes, pagination, concurrency and
CLI/MCP recovery. See [storage support](STORAGE.md) for tested providers.

## First-use trial

Use one new participant on each platform: Linux, macOS and Windows 11 x64,
with agent clients installed and signed in. Give each the README and release,
then time installation through the [cross-agent demo](../demo/demo.md). Target: under five minutes, with both
authors in checkpoint history and the final report saved.

Record OS/CPU, release hash, elapsed time and delays over 30 seconds. Fix blockers
and retest with a new participant. Exclude secrets and private model output.

## Publish a reviewed candidate

The [release workflow](SIGNED-RELEASES.md#run-the-workflow) creates a draft after
checks and signing pass. Review its notes and assets before publishing.
