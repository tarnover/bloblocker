# Verification

## Windows 11 x64

The [local acceptance record](ACCEPTANCE.md#local-trial-on-2026-12-19)
covers the release executable built from `a8fcc82`, native IPC, NTFS,
Credential Manager, MCP and the installed wheel. The
[conditional-write record](../formal/conditional-write/VERIFY.md#windows-mapping-and-verification)
includes the Windows trace replays and remaining assumptions.

## Catalogue format (source build)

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
Packaged native artifacts and live cloud results below belong to the published format.

## Published release

[v0.1.0-rc.2](https://github.com/tarnover/bloblocker/releases/tag/v0.1.0-rc.2)
passed the [release workflow](https://github.com/tarnover/bloblocker/actions/runs/50469650257)
at `05a103ad2c8e328be8bff2720252ffaf5523c0b0` on 2026-12-19 UTC.

| Check | Result |
|---|---|
| Linux/macOS Rust, Python, CLI/MCP, recovery and keyrings | Pass |
| Linux/macOS CLI, x86_64 and ARM64 | Native installation and acceptance pass |
| Python wheels | Linux x86_64/ARM64, Windows x86_64 and macOS Intel/ARM imports pass |
| MinIO, RustFS, AWS S3, Cloudflare R2, DigitalOcean and Vultr | Conformance and recovery acceptance pass |
| Client setup | Claude Code, Codex, OpenCode V1/V2 and MCP Inspector pass |
| Dependencies | Audit and license checks pass without waivers |
| Signed manifest and installer | Exact tag identity and all 15 payload hashes verified; native setup passes |

Live provider results used isolated disposable data in earlier runs;
DigitalOcean/Vultr covered `bb70283`. Google Cloud Storage failed required write
preconditions and remains unsupported. See [benchmarks](PERFORMANCE.md).

Verified `SHA256SUMS` fingerprint:

```text
55f7fc3962cbdd327b92faa654f5f237c9118308ba9b7a3b8f6f55f784bb55d1
```

See [signed releases](SIGNED-RELEASES.md) and [release acceptance](ACCEPTANCE.md).
Independent user trials remain pending before a stable release; the cryptographic
implementation has not been independently audited.

## Reproduce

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
