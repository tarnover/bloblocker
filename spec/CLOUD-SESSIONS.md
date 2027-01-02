# Use Blob in cloud coding sessions

Claude Code on the web runs each session on a fresh cloud machine, so it cannot
reach a locker on your computer. Instead, run Blob inside the session and point it
at an S3-compatible bucket. Encryption and decryption happen in the session; the
bucket holds only ciphertext. No hosted Blob endpoint is involved.

[examples/cloud-mcp.sh](../examples/cloud-mcp.sh) recovers the locker on the new
machine, creates a scoped token and starts the MCP server.

## Before you start

**Use a separate locker for cloud work.** The recovery phrase is stored as an
environment variable. Anyone who can use that cloud environment, and any command
run in its sessions, can read it and decrypt the whole locker. Do not use the
phrase of a locker that holds anything you would not give to those sessions.

Each new machine also accepts the bucket's current contents as the latest, because
it has no earlier record to compare with. It cannot detect that storage was rolled
back to an older state.

This setup needs a session started with one repository. Project threads and
sessions with several repositories do not load a repository's `.mcp.json`.

## 1. Create the locker on your computer

Create an empty bucket and an access key limited to it, with permission to list,
read, write and delete objects. With those credentials in your shell:

```sh
export BLOB_HOME="$HOME/.blob-cloud"
blob init --backend s3 --bucket YOUR_BUCKET --prefix blob/ --region YOUR_REGION
blob connect claude-code --skill
```

Add `--endpoint https://YOUR_S3_ENDPOINT` for providers other than AWS. Save the
recovery phrase. The last command points Claude Code on your computer at this
locker, so both places share it; skip it to keep your current connection. See
[storage setup](STORAGE.md#create-a-separate-s3-locker) for credentials and tested
providers.

## 2. Configure the cloud environment

In the environment's settings at claude.ai/code, add these variables:

| Variable | Value |
|---|---|
| `BLOB_RECOVERY_PHRASE` | The cloud locker's 24 words |
| `BLOB_S3_BUCKET`, `BLOB_S3_REGION` | Your bucket and region |
| `BLOB_S3_PREFIX` | `blob/` (the prefix used above) |
| `BLOB_S3_ENDPOINT` | Only for providers other than AWS |
| `BLOB_S3_ACCESS_KEY_ID`, `BLOB_S3_SECRET_ACCESS_KEY` | The bucket's access key |

Under network access, keep the default package manager hosts and allow
`tuf-repo-cdn.sigstore.dev`, which the installer uses to verify the release
signature. The defaults include AWS S3 and Cloudflare R2. For another provider,
allow its endpoint too.

Set the setup script to:

```sh
set -e
installer=$(mktemp)
curl -fsSL -o "$installer" https://raw.githubusercontent.com/tarnover/bloblocker/b84ac4ffe7a9fb0e2cda7da0b787c32eb49fe86b/scripts/install-github-release.sh
echo "a133517e5aca8cb7f547488837b58ac5003c14cd507bbe5314b76caffcc1edcb  $installer" | sha256sum --check
sh "$installer" --version v0.2.3 --no-setup --no-modify-path --prefix /usr/local
```

This runs one reviewed copy of the installer, because the environment also holds
your recovery phrase. Later changes to the repository cannot affect it. To upgrade
Blob, copy this block from the guide again.

## 3. Add the server to your repository

Copy `examples/cloud-mcp.sh` to `.blob/cloud-mcp.sh` in the repository you work in,
and add this to its `.mcp.json`:

```json
{
  "mcpServers": {
    "blob-cloud": { "command": "sh", "args": [".blob/cloud-mcp.sh"] }
  }
}
```

Commit both files to the branch your sessions start from. Neither contains a
secret. To include the handoff skill, also copy `skills/blob` to
`.claude/skills/blob`.

On your computer, decline `blob-cloud` if Claude Code asks to approve it. The
script stops outside cloud sessions, and `blob connect` already covers local use.

## 4. Check it

Start a new cloud session and ask:

> Use Blob to save "Hello from the cloud" as cloud-note.txt in the getting-started
> namespace, then read it back.

Ask for the same file in another cloud session, or on your computer if you connected
it above. If the tools are missing, ask the session to run
`sh .blob/cloud-mcp.sh </dev/null`; it prints what needs fixing.

To cut off cloud access, delete the bucket's access key at your storage provider.
Removing the environment variables does not undo a phrase that has already leaked;
create a new locker in that case.
