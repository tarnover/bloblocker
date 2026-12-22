# Try Blob with your agents

Use your own agents and Blob locker to carry real findings between sessions.
The sample apps give you a small, repeatable task to work on.

| Start here | What you will see |
| --- | --- |
| [Resolve a webhook incident](handoff.md) · 10 minutes | A fresh session fixes missing and duplicate deliveries from pinned findings. |
| [Compare work across branches](worktrees.md) · 10 minutes | Two workers publish evidence; a reviewer chooses and merges. |
| [Hand over an incident](incident.md) · 5 minutes | The next responder continues without repeating completed checks. |

## Before you begin

1. [Install Blob](../QUICKSTART.md) and create your locker through setup.
2. Connect both agents to that same locker, then restart them. The handoff skill
   is recommended; the prompts also work without it.
3. Have Git and Python 3.10+ installed.

You can use two different agents or two fresh sessions of the same agent.
A local locker works for sessions on one machine; no S3 account is needed.

## Prepare the sample app

```sh
git clone https://github.com/tarnover/bloblocker.git
cd bloblocker
```

Choose a walkthrough above and run its `prepare` command. This only creates the
sample app and instructions; your connected agents do the work and save it in
Blob. On Windows, use `py -3` instead of `python3`.

## Connections and working directories

Both agents need access to the printed artifact namespace and `checkpoints`.
Start each session in its sample app or worktree so Blob records the right Git
context. For a global connection, see [worktree setup](../QUICKSTART.md#parallel-sessions-and-git-worktrees).

Keep the generated task ID. The next session should retrieve the findings from
Blob without receiving the old conversation.
Git keeps code and merges; Blob keeps versioned evidence and checkpoints.
For governed workers, [pair the workflow with Symbiont](../spec/SYMBIONT.md).

Afterward, keep or remove the sample directory. Saved artifacts remain in your
locker under the printed namespace.
