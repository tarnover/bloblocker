# Start locally, then connect your agents

## Install

### Linux and macOS

Supports Linux x86_64/ARM64 with glibc 2.28+, and Apple Silicon/Intel Macs.
Run in Terminal:

```sh
curl -fsSL https://blob.locker/install.sh | sh
```

Choose your apps and whether to install the handoff skill, save the recovery phrase
and complete the word checks. Then
restart the apps. Setup verifies the release, configures your terminal path,
creates a local locker if needed and connects your clients. Existing lockers
are kept. Setup saves and reads a small test note, then shows a prompt for your
connected app and the exact result to expect. Open a new terminal to use `blob`.

### Windows 11 x64

Follow [verified MSI setup](spec/SIGNED-RELEASES.md#windows-11-x64), then open
**Set up Blob** from Start. Save the recovery phrase, choose whether to install
handoff skills, connect your apps and complete the first-note check.
The MSI includes the required runtime and adds
`blob` to your user PATH. Open a new PowerShell window and restart connected apps.

## Try a handoff

Connect two agents to the same locker, then try the [webhook incident exercise](examples/handoff.md).
One session investigates missing and duplicate deliveries, then saves its evidence.
Close it; a fresh session retrieves the findings, fixes the causes and verifies recovery. The guide
includes sample setup and two copyable prompts; it needs Git and Python 3.10+.

## See it work

For a quick connection check, save and retrieve a test note:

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

For handoffs, research, shared guidelines and parallel work, try the
[copyable prompt recipes](https://blob.locker/docs/#prompt-recipes).

## Install options

On Linux/macOS, pass options after `sh -s --`. To select apps ahead of setup:

```sh
curl -fsSL https://blob.locker/install.sh | sh -s -- \
  --client claude-code --client codex --skill
```

Setup still uses your terminal for recovery-phrase checks. Without a skill flag,
it asks whether to install handoff skills. Windows **Set up Blob** offers the same
choice. Skills support Claude Code, Codex, OpenCode, Cursor, Pi and Antigravity;
Claude Desktop uses an MCP connection. Cursor skills and native Pi setup require
Blob v0.2.1 or later.

| Shell option | Effect |
|---|---|
| `--client CLIENT` | Choose an app; repeat to connect several. |
| `--skill` | Install handoff skills for supported selected apps without asking. |
| `--no-skill` | Connect apps without installing or updating skills. |
| `--version VERSION` | Choose a published release; defaults to `v0.2.1`. |
| `--prefix PATH` | Install under `PATH/bin`; defaults to `~/.local/bin`. |
| `--no-setup` | Install only; skip locker and app setup. Cannot be combined with `--client`. |
| `--no-modify-path` | Leave shell startup files unchanged. |
| `--help` | Show options without installing. |

Use one skill flag at a time; neither combines with `--no-setup`.
Already installed? Use `blob connect <client> --skill` for supported clients.
For a custom skills directory, use [`blob connect --skill-dir`](#connect-more-apps).
[Read the installer](https://blob.locker/install.sh).

### Build from source

From a repository checkout, build with the Rust version in `Cargo.toml`:

```sh
cargo build --release -p blob-cli --locked
export PATH="$PWD/target/release:$PATH"
```

On Windows, build with the MSVC Rust toolchain and Visual C++ build tools. In
PowerShell, run the same `cargo build` command, then set
`$env:Path = "$PWD\target\release;$env:Path"` instead of `export PATH`.

See [signed releases](spec/SIGNED-RELEASES.md) for manual verification. To upgrade,
stop the daemon and close connected apps when idle. Rerun the Linux/macOS installer
or install the newer Windows MSI, then run `blob daemon start` and reopen the apps.
Do not reinitialize the locker.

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
requires both the phrase and stored data. Blob uses Linux Secret Service,
macOS Keychain or Windows Credential Manager when available. Otherwise it
asks for a passphrase; use `blob daemon start` to unlock after restarting.
Keep both secrets out of agent prompts and repository files.

### macOS startup

On macOS the full daemon socket path must fit in 103 bytes, including
`/run/lockerd.sock` for a custom `BLOB_HOME`. If setup rejects a long path,
choose a shorter home. For an existing locker, use a short symlink to the
same home and run `blob doctor`. Keep the original store and configuration.
If an older setup failed after creating the locker, use `blob phrase show`
privately once the daemon starts.

To start a locker at login, run `blob daemon install` with the same
`BLOB_HOME` you use for that locker. The default job keeps the name
`com.blob.locker.plist`. Each custom home gets a separate file that records
its absolute path. Use the exact `installed` path printed by the command.
For the default locker, load it with

```sh
job="$HOME/Library/LaunchAgents/com.blob.locker.plist"
launchctl bootstrap "gui/$UID" "$job"
```

For a custom locker, set `job` to its printed path instead. To update a loaded
job, run `launchctl bootout "gui/$UID" "$job"` while clients are idle, rerun
`blob daemon install` for that home and bootstrap the job again. To remove
it, boot it out and move just its plist out of `~/Library/LaunchAgents`.
Older custom installs used the default job name. Check whether you still need
that job before removing it. A passphrase-protected locker still needs an
interactive `blob daemon start` to unlock it.

### Connect more apps

Run the commands for your clients, then restart them:

```sh
blob connect claude-code --skill
blob connect codex --skill
blob connect opencode --skill
blob connect antigravity --skill  # v0.1.2+
blob connect cursor --skill      # v0.2.1+
blob connect pi --skill          # v0.2.1+
blob connect claude-desktop
```

These register MCP; `--skill` also installs the handoff skill for coding agents.
Changed files are backed up.
Default scopes allow writes to `projects/**`, `checkpoints` and `getting-started`,
and reads from `memory/**`. Use explicit `--scope`
arguments to customize access. Client approval settings stay unchanged.

For custom installations, add `--skill-dir PATH` alongside `--skill` to select
the skills root; `blob/SKILL.md` is created beneath it. An explicit skills root
is required when combining `--skill` with `--config-file`.
OpenCode honors `OPENCODE_CONFIG` and detects
V1/V2 layouts; `--opencode-format v1` or `v2` overrides detection. Other MCP
clients can use `blob connect print` and [the skill](skills/blob/SKILL.md).

### Cursor and Pi

[Cursor](https://cursor.com/docs/context/mcp) and
[Pi v0.99.0+](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/mcp.md)
connect natively with Blob v0.2.1 or later. Add the optional handoff skill:

```sh
blob connect cursor --skill
blob connect pi --skill
```

Cursor uses `~/.cursor/mcp.json` and `~/.cursor/skills/blob/SKILL.md`.
Pi uses `~/.pi/agent/mcp.json` and `~/.pi/agent/skills/blob/SKILL.md`, or the
directory selected by `PI_CODING_AGENT_DIR`.
Restart Cursor and enable Blob in its MCP settings. Run `pi mcp list` to check
Pi's connection; use `/reload` in an existing Pi session.

On Blob v0.2.0, use `blob connect cursor` without `--skill`. For Pi, run
`blob connect print` and merge its `mcpServers.blob` entry into
`~/.pi/agent/mcp.json`, keeping the token private. Add `"exposure": "direct"`
to the Blob entry.

Try saving a checkpoint in Cursor, then ask Pi to resume the same task ID.
Both clients must connect to the same locker. For file uploads across projects,
add repository paths to `mcp.allowed_roots` in Blob's `config.toml`.

### Google Antigravity

Google Antigravity works with Blob through stdio MCP. With Blob v0.1.2 or later,
initialize your locker with `blob init` if needed, then run:

```sh
blob connect antigravity --skill
```

This adds Blob to `~/.gemini/config/mcp_config.json` and installs the handoff
skill at `~/.gemini/config/skills/blob/SKILL.md`. Existing servers are preserved;
changed configs and skills are backed up. Restart Antigravity, then ask:

> Use Blob to save "Hello from Antigravity" as antigravity.txt in the getting-started
> namespace, then read it back.

You should see the same text returned. Approve the tool calls if prompted.

For older Blob versions or manual setup, run `blob connect print` and merge its
`blob` entry into `mcpServers` in the same config. Keep the printed absolute
`command`, `args` and complete `env`; keep the token-bearing config private.
Optionally copy [the skill](skills/blob/SKILL.md) to the path above, the shared
`~/.agents/skills/blob/SKILL.md`, or `<repo>/.agents/skills/blob/SKILL.md`.
See Google's [MCP guide](https://antigravity.google/docs/mcp/) and
[skill discovery guide](https://antigravity.google/docs/customization-discovery/).
For file uploads, downloads and automatic Git context across repositories, add
the needed repository/worktree paths to `mcp.allowed_roots` in Blob's `config.toml`.
The MCP server's working directory is already allowed, unless the client starts
it in your home directory or the filesystem root.

### Symbiont

Blob v0.2.0 adds `blob connect symbiont` for scoped project connections.
Symbiont controls tool policy, approvals and execution; Blob stores shared state.
Use Symbiont v3.0.2 or later on Linux or macOS. Follow the
[pairing guide](spec/SYMBIONT.md) for installation, project setup and a governed handoff.

Do not mount a live locker or its credentials into a sandbox to make stdio setup work.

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

Blob v0.2.0 adds [local activity logs, version diffs and cleanup](spec/INSPECTION.md).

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
