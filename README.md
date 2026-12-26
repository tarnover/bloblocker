<p align="center">
  <a href="https://blob.locker/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="site/images/logo-white.png">
      <img src="site/images/logo.png" alt="blob.locker" width="600">
    </picture>
  </a>
</p>

<h3 align="center">Start in Claude Code. Pick up in Codex.</h3>

<p align="center">
  <a href="https://github.com/tarnover/bloblocker/actions/workflows/ci.yml"><img src="https://github.com/tarnover/bloblocker/actions/workflows/ci.yml/badge.svg?branch=main&amp;event=push" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-8b1aff?style=flat" alt="License: Apache-2.0"></a>
  <a href="https://blob.locker/docs/"><img src="https://img.shields.io/badge/docs-blob.locker-4c9b78?style=flat" alt="Docs: blob.locker"></a>
  <a href="#python"><img src="https://img.shields.io/badge/SDK-Python-3776ab?style=flat" alt="SDK: Python"></a>
  <a href="spec/STORAGE.md"><img src="https://img.shields.io/badge/storage-local%20%2B%20S3-416b86?style=flat" alt="Storage: local and S3-compatible"></a>
  <a href="spec/MCP.md"><img src="https://img.shields.io/badge/MCP-5%20tools-8b1aff?style=flat" alt="MCP: 5 tools"></a>
  <a href="https://github.com/tarnover/bloblocker/releases/latest"><img src="https://img.shields.io/github/v/release/tarnover/bloblocker?style=flat&amp;color=4c9b78" alt="Latest release"></a>
  <a href="QUICKSTART.md#install"><img src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-416b86?style=flat" alt="Platforms: Linux, macOS and Windows"></a>
</p>

<p align="center">
  <strong><a href="https://blob.locker/">Website</a> · <a href="https://blob.locker/docs/">Docs</a> · <a href="QUICKSTART.md">Quickstart</a> · <a href="examples/README.md">Demos</a> · <a href="spec/MCP.md">MCP protocol</a> · <a href="spec/STORAGE.md">Storage</a></strong>
</p>

Save findings, files and the next step in an explicit checkpoint.
Resume in Codex or any other connected agent, without pasting the old conversation.
Encrypted on your machine. Stored where you choose.

- **Handoffs:** save and resume task state with five MCP tools and a bundled skill.
- **Worktrees:** checkpoints record repository, branch and commit.
- **Versioned evidence:** pin file revisions and detect conflicting updates.
- **Your storage:** a local directory or S3-compatible bucket; no Blob account needed.

## Get started

| Platform | Supported builds | Install |
|---|---|---|
| Linux | x86_64 and ARM64, glibc 2.28+ | Terminal command below |
| macOS | Apple Silicon and Intel | Terminal command below |
| Windows 11 | x64 | [Verified MSI setup](spec/SIGNED-RELEASES.md#windows-11-x64) |

On Linux or macOS, paste this into your terminal:

```sh
curl -fsSL https://blob.locker/install.sh | sh
```

Choose your apps and whether to add the handoff skill, save the recovery phrase,
then restart the apps. Setup installs
the signed release, configures your terminal path and connects your clients.
Setup connects Claude Desktop, Claude Code, Codex, OpenCode, Cursor,
[Pi](QUICKSTART.md#cursor-and-pi) and [Google Antigravity](QUICKSTART.md#google-antigravity).
Coding agents support the optional handoff skill. See [installer options](QUICKSTART.md#install-options)
for `--client`, `--skill` and `--no-skill`. Native Pi setup and Cursor skill
installation require Blob v0.2.1 or later.
Blob v0.2.0 adds `blob connect symbiont` for scoped project connections.
[Pair with Symbiont](spec/SYMBIONT.md) for tool policy and protected run journals.
Use Symbiont v3.0.2 or later on Linux or macOS.

On Windows, install the MSI and open **Set up Blob** from Start. It includes the
required runtime and adds `blob` to your user PATH.

Try the [webhook incident handoff](examples/handoff.md): one agent investigates;
a fresh session retrieves the evidence, fixes the delivery failures and verifies recovery.
Use the [first-note check](https://blob.locker/#first-use) to troubleshoot a
connection. The [quickstart](QUICKSTART.md) covers setup and source builds.

## See it work

[Watch the 79-second Claude Code → Codex handoff](https://blob.locker/#handoff).

Try a [webhook incident handoff](examples/handoff.md),
[compare two worktrees](examples/worktrees.md), or
[hand over an incident](examples/incident.md).
Use your installed Blob locker and real connected agents.
[Set up and choose a demo](examples/README.md); the handoff skill is optional.

A shared Markdown file is often enough for sequential work. Blob adds pinned
artifact versions, conflict checks and per-client access scopes. Agents save
state explicitly; Blob doesn't import conversations or transfer working trees.
Git still handles code and merges.

## Storage and tokens

Local storage is the default. Remote storage is tested with AWS S3, Cloudflare R2,
DigitalOcean Spaces, Vultr, MinIO and RustFS. Follow [storage setup](spec/STORAGE.md)
to create or recover a remote locker; changing backend settings does not migrate data.

Each client receives its own scoped token. See [default scopes and connection options](QUICKSTART.md#connect-more-apps), or choose access with `--scope`.
Delete requires `d`. Revoke a client with `blob token revoke NAME`.

## Python

From the checkout, run `python -m pip install .`. Put the CLI on `PATH` or set
`BLOB_BINARY`.

```python
import bloblocker as bl

locker = bl.connect()
artifact = locker.put('projects/demo', 'review.md', '# Review\n')
locker.checkpoint(
    task='review', status='in_progress', summary='Review saved.',
    next_action='Implement the findings.', if_version=0,
    artifacts=[{'uri': f'{artifact.uri}@{artifact.version}'}],
)
state = locker.resume('review')
```

## Documentation

| Topic | Guide |
|---|---|
| Prompt recipes | [Handoffs, research and parallel work](https://blob.locker/docs/#prompt-recipes) |
| Setup and handoffs | [Quickstart](QUICKSTART.md) · [Demos](examples/README.md) · [Agent guide](agent-guide.md) · [Agent skill](skills/blob/SKILL.md) |
| Storage | [Providers and recovery](spec/STORAGE.md) · [Cloud coding sessions](spec/CLOUD-SESSIONS.md) |
| Inspection | [Activity logs, version diffs and cleanup](spec/INSPECTION.md) |
| Reference | [MCP](spec/MCP.md) · [Storage format](spec/FORMAT.md) · [Design](DECISIONS.md) |
| Validation | [Verification](spec/VERIFICATION.md) · [Benchmarks](spec/PERFORMANCE.md) |
| Releases | [Signed installation](spec/SIGNED-RELEASES.md) · [Acceptance](spec/ACCEPTANCE.md) |

## Contributing

See [AGENTS.md](AGENTS.md) for repository guidance. Include reproduction steps
for bugs and run checks relevant to your change:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build -p blob-cli --locked
BLOB_BINARY="$PWD/target/debug/blob" python3 demo/e2e.py
```

Use disposable test lockers and keep secrets out of commits. Keep docs and release
notes focused on usage and user-facing changes. For Windows PowerShell commands,
see [native acceptance](spec/ACCEPTANCE.md#windows-11-x64). See [website development](site/README.md)
for site changes.

## Security

Blob trusts the local OS account. Stored content is untrusted, and backend
operators can see access patterns and delete data. Read [SECURITY.md](SECURITY.md)
for trust boundaries and private reporting.

## License

Copyright 2026 Tarnover, LLC. [Apache-2.0](LICENSE). See [NOTICE](NOTICE).
Bundled fonts, provider logos and demo music retain their own terms;
see [asset credits](site/README.md#content-and-assets).
