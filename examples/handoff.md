# Fix a failed build across agents

**The moment:** the first agent has found the bug, but you need to switch sessions.
The next one gets the evidence and a next step without a pasted conversation.
The replay uses real Blob with scripted MCP sessions, not Claude Code or Codex.
Use the prompts below to try those agents yourself.

<!-- demo:handoff -->

## Try it yourself

From the [cloned repository](README.md#run-the-examples), prepare a new folder:

```sh
python3 examples/demos.py prepare handoff --directory ../blob-handoff-demo
```

On Windows, replace `python3` with `py -3`.
Open an already-connected agent in `../blob-handoff-demo/app`.
Both agents need the same locker and access to the printed artifact namespace
and `checkpoints`. See [connection and working-directory setup](README.md#try-it-with-your-agents).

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

In the scripted replay, a separate check confirms that zero-size input is rejected. The next
session retrieves that result and the original finding even after a newer note
has been saved. Pinned references preserve the intended revision while it is retained.

To run just the scripted check:

```sh
python3 examples/demos.py run handoff
```

[Next: compare two worktrees](worktrees.md) · [All demos](README.md)
