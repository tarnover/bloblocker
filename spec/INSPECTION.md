# Inspect saved work

Available in Blob v0.2.0 and later. These commands run locally without an agent.

```sh
blob log projects/demo/findings.md
blob diff projects/demo/findings.md
blob diff projects/demo/findings.md --from 1 --to 3
blob log --agent AGENT_NAME --limit 25
blob log --run-id RUN_ID
blob gc
```

`log TARGET` lists retained versions. `diff` compares the latest two by default,
prints a unified text diff or a binary size summary, and accepts up to 8 MiB per
version. Pins in unfinished checkpoints protect versions from the history limit,
but not from deletion or expiry.

`log` without a target reads recent activity from this machine's daemon log.
It requires administrator access, filters exact agent/run IDs, and reads at most
the last 8 MiB. Use the connection's printed `token_name` or `blob token ls` to
find `AGENT_NAME`. It is not a complete locker-wide or tamper-proof audit trail.
`BLOB_RUN_ID` labels ordinary calls; Symbiont supplies its protected run UUID so
operators can correlate activity with its verified journal. No file contents or
tokens are recorded in the activity log. It records opaque object IDs and
versions, omitting namespace and object names.

Blob also cleans up every ten minutes. `blob status` shows the latest result under
`cleanup`, or `null` if none has finished since the daemon started.

`gc` requires administrator access and applies configured TTL and retention
rules. It can delete expired objects and old versions. Review those settings
before running it. All three commands support `--json` for automation.
