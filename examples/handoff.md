# Fix a failed build across agents

Claude Code investigates a failing build, saves its findings in Blob, and stops.
A fresh Codex session reads the evidence and finishes the fix without the old
conversation. Watch the real handoff, then try it with your agents.

<!-- recording:handoff -->

## Try it yourself

First [install Blob and connect both agents](README.md#before-you-begin).
From the [cloned repository](README.md#prepare-the-sample-app), prepare a new folder:

```sh
python3 examples/demos.py prepare handoff --directory ../blob-handoff-demo
```

On Windows, replace `python3` with `py -3`.
Open an already-connected agent in `../blob-handoff-demo/app`.
Both agents need the same locker and access to the printed artifact namespace
and `checkpoints`. See [connection and working-directory setup](README.md#connections-and-working-directories).

**Ask the first agent:**

```text
Read DEMO.md and follow Session A. Investigate the failing tests and check an
alternative explanation. Save the findings, test output and checkpoint in
Blob, then stop without changing the code.
```

Close that session. Open a different agent or a fresh session in the same app.

**Ask the next agent:**

```text
Read DEMO.md and follow Session B. Resume the task from Blob, check its Git
context and read the pinned evidence. Show what was learned and ruled out,
then fix, test and commit locally.
```

## What success looks like

All seven tests pass, the fix is committed locally, and the checkpoint is done
with verification attached. The new session can show a finding and a completed
check it retrieved from Blob, without the old conversation.

[Next: compare two worktrees](worktrees.md) · [All demos](README.md)
