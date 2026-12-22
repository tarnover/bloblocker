# Resolve a webhook incident across agents

The queue says every event was delivered. Receivers are missing 1,592 events,
and others arrived twice. Claude Code investigates; a fresh Codex session reads
its evidence from Blob and fixes both causes without the old conversation.

<!-- recording:handoff -->

## Try it yourself

First [install Blob and connect both agents](README.md#before-you-begin).
From the [cloned repository](README.md#prepare-the-sample-app), prepare a new folder:

```sh
python3 examples/demos.py prepare handoff --directory ../blob-handoff-demo
cd ../blob-handoff-demo/app
```

On Windows, replace `python3` with `py -3`.
Open an already-connected agent in the sample app. Both agents need the same
locker and access to the printed artifact namespace and `checkpoints`.
See [connection and working-directory setup](README.md#connections-and-working-directories).

The sample uses SQLite and a local receiver: 2,400 events across three tenants,
503 responses, lost acknowledgments and a worker restart. No external service
or cloud account is needed.

**Ask the first agent:**

```text
Read DEMO.md and follow Session A. Investigate the webhook incident and check
an alternative explanation. Save the findings, diagnostic output and checkpoint
in Blob, then stop without changing the code.
```

Close that session. Open a different agent or a fresh session in the same app.

**Ask the next agent:**

```text
Read DEMO.md and follow Session B. Resume the task from Blob, check its Git
context and read the pinned evidence. Show what was learned and ruled out,
then fix, add regression tests, replay the incident and commit locally.
```

## What success looks like

The new session retrieves the investigation from Blob, adds regression tests,
and commits the fix locally. All tests pass, and the replay receives all 2,400
events with zero missing or duplicate deliveries, with faults and restart enabled.
The completed checkpoint includes verification.

The recorded run passed 21 tests. Your agent may add a different number; the
recovery checks stay the same. You can verify the result yourself:

```sh
python3 -m unittest -v
python3 incident.py --events 2400
```

This is a local receiver simulation, not a throughput benchmark or a guarantee
of exactly-once delivery to arbitrary HTTP services.

[Next: compare two worktrees](worktrees.md) · [All demos](README.md)
