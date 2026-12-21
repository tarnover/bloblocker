# Storage support

Blob uses local directories or S3-compatible storage. Local storage is the default.

| Backend | Status |
|---|---|
| Local directory | Tested on Linux, macOS and Windows 11 x64 (NTFS) |
| AWS S3, Cloudflare R2, DigitalOcean Spaces, Vultr | Live conformance and handoff/recovery tests pass |
| MinIO, RustFS 1.0.7 | Local-server conformance and handoff/recovery tests pass |
| Google Cloud Storage XML API | Unsupported: failed required S3 write preconditions |
| Other S3-compatible services | Require conditional-write and handoff/recovery validation |

See [verification](VERIFICATION.md) and [benchmarks](PERFORMANCE.md).

## Local storage

New lockers created by guided setup use local storage. Objects live in
`~/.blob/store` on Linux/macOS or `$HOME\.blob\store` on Windows. Setting
`BLOB_HOME` changes the locker directory; objects live in its `store` subdirectory.
`BLOB_HOME` holds local configuration and daemon state even when objects are stored in S3.

See the [quickstart](../QUICKSTART.md) for installation and app connections.

## Create a separate S3 locker

Create a bucket first, with credentials that can list, read, write and delete
objects under the chosen prefix. Configure credentials through environment
variables, an AWS profile or a credential process. Native SSO is not compiled in;
use a credential process when needed.

```sh
export BLOB_HOME="$HOME/.blob-remote"
blob init --backend s3 --bucket YOUR_BUCKET --prefix blob/ --region YOUR_REGION
blob doctor --backend-probe
blob connect claude-code --skill
```

On Windows PowerShell, replace the `export` line with
`$env:BLOB_HOME = "$HOME\.blob-remote"`; the `blob` commands are the same.
Use `$env:AWS_PROFILE = 'PROFILE_NAME'` to select an AWS profile in PowerShell.

For other providers, add `--endpoint https://YOUR_S3_ENDPOINT` and use their
required region. Start with a dedicated empty prefix. Initialization checks
conditional writes and rejects incompatible backends; the probe creates and
removes temporary objects. A passing probe is not a full provider validation.

Keep `BLOB_HOME` set for later commands. `blob connect` records it for the client,
backing up the previous registration. Restart the client, then follow
[See it work](../QUICKSTART.md#see-it-work). Connect each additional app to this
same `BLOB_HOME` to share the locker.

Credentials must be available when the daemon starts. `blob connect` does not
copy AWS credentials or `AWS_PROFILE` into app settings. With shell-only
credentials, run `blob daemon start` in that shell before opening the app.

This creates a new locker; it does not migrate an existing local locker.

## Use an existing S3 locker on another machine

Configure storage credentials and choose a fresh `BLOB_HOME`. Use the original
bucket, prefix, region and any `--endpoint` option:

```sh
export BLOB_HOME="$HOME/.blob-remote"
blob init --recover --backend s3 --bucket YOUR_BUCKET --prefix blob/ --region YOUR_REGION
blob doctor --backend-probe
blob connect claude-code --skill
```

Enter the original recovery phrase privately when prompted. Reconnect each app
on this machine and restart it, then read a note saved on the first machine.
Recovery requires both the phrase and the stored objects. Before writing on the
new device, import a freshness checkpoint exported by a trusted device:

```sh
# Original device; keep this file separately from the bucket.
blob doctor --export-checkpoint locker.checkpoint
# New device, after recovery.
blob doctor --import-checkpoint locker.checkpoint
```

Without a checkpoint, `blob doctor --trust-storage` explicitly accepts the current
snapshot. A phrase alone cannot tell whether storage returned the newest data.

## Upgrade an older locker

Catalogue migration and freshness checkpoints require v0.1.0-rc.3 or later.

Upgrade every client, pause writers and GC on every device, and keep a full backup.
On a device with trusted storage and its existing cache, run:

```sh
blob doctor --migrate-namespace-keys --migrate-catalogues
```

Migration preserves encrypted payloads and history; rerunning it is safe. Older
clients cannot read or write the activated format. Export a checkpoint for other
devices before restarting them. Migration cannot recover legacy objects omitted
from storage listings that no device has observed.

## Backups

Stop the daemon before snapshotting a local store. Keep recovery material
separately. File-sync mounts are not supported as live backends.

Quiesce all clients before intentionally accepting a whole older backup with
`blob doctor --accept-storage-backup --trust-storage`. This resets local revision
floors and removes key pins for namespaces absent from that backup. Pins for
remaining namespaces and other lockers stay intact. Restart other local clients
afterward; other devices keep their own floors. Keep the phrase and a recent
freshness checkpoint outside the backed-up store.
