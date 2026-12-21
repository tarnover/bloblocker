# See what carries over

An investigation, a decision, the next step. Try three small examples of work
surviving a change of agent or session.

| Start here | What you will see |
| --- | --- |
| [Fix a failed build](handoff.md) · 5 minutes | A fresh session finishes a fix from pinned findings. |
| [Compare work across branches](worktrees.md) · 10 minutes | Two workers publish evidence; a reviewer chooses and merges. |
| [Hand over an incident](incident.md) · 5 minutes | The next responder continues without repeating completed checks. |

The failed-build demo includes a real Claude Code → Codex video. Every walkthrough
also has prompts for your agents and an automated replay from **scripted MCP
sessions using real Blob**, with no model calls. The app and incident are offline fixtures.

## Run the examples

Install [Blob v0.2.0 or later](../QUICKSTART.md), Git and Python 3.10+, then:

```sh
git clone https://github.com/tarnover/bloblocker.git
cd bloblocker
python3 examples/demos.py run all
```

On Windows, use `py -3` instead of `python3`. Set `BLOB_BINARY` or pass
`--binary /path/to/blob` if Blob is not on your PATH.

The runner creates and removes a temporary local locker and workspace. It uses
a disposable file-backed key for these synthetic fixtures, leaves your existing
locker and app settings alone, and needs no cloud credentials or model account.

## Try it with your agents

Follow a walkthrough's `prepare` command. It creates an app and task-specific
prompts in a new directory. Connect both agents to the same locker, with access
to the printed artifact namespace and `checkpoints`. Each MCP session must start
in its fixture checkout so automatic Git context identifies the right branch.
If you use a global connection, see [worktree setup](../QUICKSTART.md#parallel-sessions-and-git-worktrees).

Use Claude Code followed by Codex, OpenCode, Antigravity, or two fresh sessions
of the same agent. Keep the generated task ID; do not paste the old conversation.
The useful result is what the new session can retrieve and verify.

Git keeps the code and merges. Blob keeps the versioned findings and checkpoints.
For policy-controlled workers, [pair the same workflow with Symbiont](../spec/SYMBIONT.md).

Afterward, remove the generated directory if you no longer need its local commits.
Agent-created artifacts remain in the printed namespace; the setup runs no
cleanup against your locker.
