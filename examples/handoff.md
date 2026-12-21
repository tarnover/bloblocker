# Fix a failed build across agents

**The moment:** the first agent has found the bug, but you need to switch sessions.
The next one gets the evidence and a next step without a pasted conversation.

<!-- demo:handoff -->

## Try it yourself

From the [cloned repository](README.md#run-the-examples), prepare a new folder:

```sh
python3 examples/demos.py prepare handoff --directory ../blob-handoff-demo
```

On Windows, replace `python3` with `py -3`.
Open an already-connected agent in `../blob-handoff-demo/app`.

**Ask the first agent:**

```text
Read DEMO.md and follow Session A. Investigate the failing tests, save the
findings and checkpoint in Blob, then stop without changing the code.
```

Close that session. Open a different agent or a fresh session in the same app.

**Ask the next agent:**

```text
Read DEMO.md and follow Session B. Resume the task from Blob, check its Git
context, read the pinned evidence, then fix, test and commit locally.
```

## What success looks like

All seven tests pass, the fix is committed locally, and the checkpoint is done
with verification attached. The replay also checks that a later edit to a finding
does not replace the version referenced by the original handoff.

To run just the scripted check:

```sh
python3 examples/demos.py run handoff
```

[Next: compare two worktrees](worktrees.md) · [All demos](README.md)
