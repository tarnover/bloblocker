# Hand over an incident

**The moment:** one responder has ruled out two causes. The next session should
continue the investigation, with enough evidence to check what was already done.

## Try it yourself

First [install Blob and connect your agents](README.md#before-you-begin).
From the [cloned repository](README.md#prepare-the-sample-app):

```sh
python3 examples/demos.py prepare incident --directory ../blob-incident-demo
```

On Windows, replace `python3` with `py -3`.
Open a connected agent in `../blob-incident-demo/app`. The service and its probes
are synthetic and offline.

**Ask the first responder:**

```text
Follow Session A in DEMO.md. Check the fixture, save the observed results in
Blob, and checkpoint the investigation. Stop before changing configuration.
```

Open a fresh session in the same app.

**Ask the next responder:**

```text
Follow Session B in DEMO.md. Resume the investigation from Blob and read the
pinned evidence. Verify the Git context, continue from the next step, and
record the resolution after the health check passes.
```

## What success looks like

The local health check passes after adjusting the timeout. Database and upstream
checks each ran once. The resolution is saved as a new version, and an operator
can inspect both versions with `blob log TARGET` and `blob diff TARGET` using
the artifact namespace printed in `START.md`.

[All demos](README.md) · [Inspect saved work](../spec/INSPECTION.md)
