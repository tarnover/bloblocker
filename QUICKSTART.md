# Start locally, then connect your agents

## Install

On macOS or Linux:

```sh
curl -fsSL https://blob.locker/install.sh | sh
```

Choose your apps, save the recovery phrase and complete the word checks. Then
restart the apps. Setup verifies the release, configures your terminal path,
creates a local locker if needed and connects your clients. Existing lockers
are kept. Setup saves and reads a small test note, then shows a prompt for your
connected app and the exact result to expect. Open a new terminal to use `blob`.

## See it work

Fully restart a connected app and open a new chat. Paste this into the app:

> Use Blob to save "Hello from Blob" as first-note.txt in the getting-started
> namespace, then read it back.

Approve Blob’s tool calls if asked. You should see a save and a read, then
**Hello from Blob**. In a fresh chat or another connected app, paste:

> Use Blob to read first-note.txt from the getting-started namespace.
> Show me its contents.

The same text confirms the note carried over. If Blob tools are missing, fully
quit and reopen the app (Cmd+Q for Claude Desktop on Mac). If it still fails,
run `blob doctor` in a new terminal. Keep your recovery phrase out of chats.

## Install options

For installation only, use `sh -s -- --no-setup` at the end of the command.
Add `--no-modify-path` to leave shell files unchanged, or `--prefix PATH` to
choose the install directory. [Read the installer](https://blob.locker/install.sh).

From a repository checkout, build with the Rust version in `Cargo.toml`:

```sh
cargo build --release -p blob-cli --locked
export PATH="$PWD/target/release:$PATH"
```

See [signed releases](spec/SIGNED-RELEASES.md) for manual verification. To upgrade,
repeat the installer, then restart the daemon and clients when idle:
`blob daemon stop` followed by `blob daemon start`. Do not reinitialize the locker.

For an older locker, follow the [storage upgrade](spec/STORAGE.md#upgrade-an-older-locker):
upgrade all clients, pause writes and GC, back up the store, then migrate its
metadata. Existing payloads and history are preserved.

## Manual setup

If you skipped guided setup:

```sh
blob init
blob doctor
```

Write down the recovery phrase privately and complete the word checks. Recovery
requires both the phrase and stored data. If no OS keyring is available, Blob
asks for a passphrase; use `blob daemon start` to unlock after restarting.
Keep both secrets out of agent prompts and repository files.

### Connect more apps

Run the commands for your clients, then restart them:

```sh
blob connect claude-code --skill
blob connect codex --skill
blob connect opencode --skill
blob connect claude-desktop
blob connect cursor
```

These register MCP; `--skill` also installs the handoff skill for coding agents.
Changed files are backed up.
Default scopes allow writes to `projects/**`, `checkpoints` and `getting-started`,
and reads from `memory/**`. Use explicit `--scope`
arguments to customize access. Client approval settings stay unchanged.

For custom installations, `--skill-dir PATH` selects the skills root and is
required with `--config-file`. OpenCode honors `OPENCODE_CONFIG` and detects
V1/V2 layouts; `--opencode-format v1` or `v2` overrides detection. Other MCP
clients can use `blob connect print` and [the skill](skills/blob/SKILL.md).

### Symbiont

Symbiont supports Blob through stdio MCP with SchemaPin verification. Until the
next release, use a [source build](#install-options). Initialize a locker if needed,
then generate the connection settings:

```sh
blob connect print
```

Use the printed `command`, `args` and `env` in Symbiont’s MCP server configuration.
Keep the generated token private. The verification key is published at
[blob.locker/.well-known/schemapin.json](https://blob.locker/.well-known/schemapin.json).

## Try a handoff

Ask the first agent:

> Use Blob to review this project's README. Save one useful improvement in
> projects/my-project as readme-review.md and checkpoint the task as readme-review.

In another agent session:

> Use Blob to resume readme-review. Read the saved finding, implement the
> improvement if appropriate, verify it, and checkpoint the result.

Inspect the saved state:

```sh
blob ckpt show readme-review
blob ls projects/my-project
blob log projects/my-project/readme-review.md
```

Checkpoints pin artifact versions. Use the last checkpoint's `version` as
`if_version` when updating; reload and reconcile on conflict. After a timeout, reread before
retrying because the write may have committed. Blob saves explicit task state,
not conversations.

## Parallel sessions and Git worktrees

Use one worktree per session and share the locker. Give independent tasks distinct
IDs; reuse an ID for handoffs. MCP checkpoints record repository, branch, HEAD and
worktree. Verify that context before continuing. Git handles code commits and
merges; checkpoints do not save uncommitted changes.

MCP discovers context from its working directory. Omit `context.cwd` when handing
off to a new worktree; use `auto_context: false` for manual context. Supply context explicitly
with the Python SDK. See the [MCP reference](spec/MCP.md#blob_checkpoint).

## Add remote storage when needed

Follow [S3 setup](spec/STORAGE.md) to create a separate remote locker or recover
one on another machine. Changing a backend setting does not migrate local data.
