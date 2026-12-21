# Verification

## Published release

[v0.1.2](https://github.com/tarnover/bloblocker/releases/tag/v0.1.2)
passed the [release workflow](https://github.com/tarnover/bloblocker/actions/runs/50706655734)
at `faa9eb7b65e727c86b0209f205a4ce01057f8745` on 2026-12-21 UTC.

| Check | Result |
|---|---|
| Linux/macOS/Windows Rust, Python, CLI/MCP and worktrees | Pass |
| CLI archives | Linux/macOS x86_64 and ARM64, Windows x64 packaged acceptance pass |
| Python wheels | Linux x86_64/ARM64, Windows x64, macOS Intel/ARM imports; ARM SDK integration pass |
| MinIO and RustFS | Conformance, recovery and retry checks pass |
| Formal checks | Models, fault probes and native traces pass |
| Dependencies | Audit and license checks pass without waivers |
| Windows MSI | Install, guided setup, upgrade, repair, downgrade rejection and uninstall pass |
| Signed manifest | Exact tag identity and all 19 payload hashes verified |
| Downloaded Linux CLI | Signed installation, Antigravity guided setup, CLI/MCP recovery and client connections pass |

The Windows ZIP checks used a runner with the Visual C++ runtime installed.
For v0.1.2, use the MSI or install the ZIP prerequisite in
[Windows setup](SIGNED-RELEASES.md#windows-11-x64); see [#17](https://github.com/tarnover/bloblocker/issues/17).

Earlier live tests passed against AWS S3, Cloudflare R2, DigitalOcean and Vultr;
DigitalOcean/Vultr covered `bb70283`. Google Cloud Storage failed required write
preconditions and remains unsupported. See [benchmarks](PERFORMANCE.md).

Verified `SHA256SUMS` fingerprint:

```text
77a097797ff05fde3b958e355043fae255fb0849b7b54afe7e5bcfaaf1d73364
```

Earlier native acceptance used signed rc.3.
Signed-download upgrades passed on Windows and macOS. The Windows restart,
sign-in and checkpoint recovery [retest passed](https://github.com/tarnover/bloblocker/issues/10#issuecomment-7881406168).
The macOS [Keychain and real login checks passed](https://github.com/tarnover/bloblocker/issues/13#issuecomment-7882393560)
for the default and two custom lockers, including isolated checkpoint recovery.
The [macOS publication update](https://github.com/tarnover/bloblocker/pull/15)
restored repeat-write and checkpoint latency and improved M2 concurrent write
throughput by 51%. Native tests and the updated formal mapping passed.
See [signed releases](SIGNED-RELEASES.md) and [release acceptance](ACCEPTANCE.md).

## Windows 11 x64

The [local acceptance record](ACCEPTANCE.md#local-trial-on-2026-12-19)
covers the release executable built from `a8fcc82`, native IPC, NTFS,
Credential Manager, MCP and the installed wheel. The
[conditional-write record](../formal/conditional-write/VERIFY.md#windows-mapping-and-verification)
includes the Windows trace replays and remaining assumptions.

## Catalogue format

The implementation in `a49c6e8` and backup recovery fix in `f7f9bcd` passed
[CI](https://github.com/tarnover/bloblocker/actions/runs/50529019812) and
[formal checks](https://github.com/tarnover/bloblocker/actions/runs/50529019857)
at `456201f`:

- Linux/macOS Rust, Python, CLI/MCP and worktree suites pass. Locally, 79 Rust
  tests passed; two opt-in S3 tests require a configured server.
- CLI/MCP lifecycle, checkpoint recovery, worktree handoffs and offline migration.
  Migration preserves payload/history bytes; the signed rc.2 client rejects the new format.
- MinIO and RustFS conformance, CLI/MCP recovery and eight SDK retry scenarios.
  The standalone retry runner also passes with AWS CLI v1 and v2.
- Independent implementation review and regression checks for older backups,
  incomplete namespace creation, missing members, revision replay and policy races.

The [formal record](../formal/conditional-write/VERIFY.md) covers conditional
writes, catalogue publication, GC barriers and monotonic revision observations.
Four bounded models pass (36,790 / 619,081 / 804,085 / 9,137 states), all 17
model fault checks detect their faults, and both real-code fault patches fail
their tests. Local, catalogue and S3 traces match; damaged traces are rejected.
An independent reader also caught a seeded implementation bug and verified a
harmless refactor using the record.

These checks assume atomic backend conditional writes. They do not prove the
whole implementation, cryptography or global freshness. A trusted checkpoint
establishes a minimum known snapshot. See [storage recovery](STORAGE.md).

## Reproduce

On Linux/macOS, run the commands below. For PowerShell, follow
[Windows acceptance](ACCEPTANCE.md#windows-11-x64).

```sh
CARGO_BUILD_JOBS=1 cargo test --workspace --locked
cargo fmt --all --check
CARGO_BUILD_JOBS=1 cargo clippy --workspace --all-targets --locked -- -D warnings
CARGO_BUILD_JOBS=1 cargo build -p blob-cli --locked
BLOB_BINARY="$PWD/target/debug/blob" python3 demo/e2e.py
BLOB_BINARY="$PWD/target/debug/blob" python3 demo/security_files.py
BLOB_BINARY="$PWD/target/debug/blob" python3 demo/worktrees.py
cargo deny check
cargo audit
```
