# blob.locker v0.2.3

Security and reliability fixes. We recommend upgrading every client of a shared locker, then restarting your agents.

- Keep listings working for every agent: content types are limited to 255 bytes and checkpoints to 256 KiB. Oversized values already saved are shortened in listings.
- Save checkpoints only with `blob_checkpoint`. `blob_put` now rejects the checkpoint content type, and resume reports the authenticated author.
- Limit each token to 16 of the 64 daemon connections, so one agent cannot lock out the others. Clients retry briefly when the daemon is busy.
- Accept connections while periodic cleanup runs. `blob status` shows the last cleanup result.
- Record failed sign-ins in `blob log`. The log is now limited to two 32 MiB files; copy `audit.log` first if you need older entries.
- Say when a checkpoint list leaves some out, and when saved evidence has an expiry date.
- Harden the [cloud session guide](https://blob.locker/docs/cloud-sessions/): the installer is checked before it runs, and the recovery phrase stays out of child processes. If you already use it, copy the new script and setup block.
- Pin every release-build action to a fixed commit, and build releases without a shared cache.

[Install](https://blob.locker/docs/quickstart/) · [Try a handoff](https://blob.locker/docs/demos/handoff/)
