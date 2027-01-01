#!/usr/bin/env sh
# Start Blob's MCP server inside a disposable cloud session, recovering an
# existing S3 locker first. See spec/CLOUD-SESSIONS.md.
set -eu

# Stdout carries the MCP protocol, so report problems on stderr.
fail() { printf 'Blob cloud setup: %s\n' "$*" >&2; exit 1; }

[ "${CLAUDE_CODE_REMOTE:-}" = true ] || fail 'this server is for cloud sessions; use blob connect on your computer.'
command -v blob >/dev/null 2>&1 || fail 'blob is not installed; check the environment setup script.'
for name in BLOB_RECOVERY_PHRASE BLOB_S3_BUCKET BLOB_S3_REGION BLOB_S3_ACCESS_KEY_ID BLOB_S3_SECRET_ACCESS_KEY; do
  eval "value=\${$name:-}"
  [ -n "$value" ] || fail "set $name in the cloud environment."
done

export AWS_ACCESS_KEY_ID="$BLOB_S3_ACCESS_KEY_ID"
export AWS_SECRET_ACCESS_KEY="$BLOB_S3_SECRET_ACCESS_KEY"
export BLOB_HOME="${BLOB_HOME:-$HOME/.blob-cloud}"
# Keep the recovery phrase out of the environment that Blob's processes inherit.
phrase=$BLOB_RECOVERY_PHRASE
unset BLOB_RECOVERY_PHRASE
ready="$BLOB_HOME/cloud-ready"
# Without a system keyring, Blob encrypts its local copy of the master key. Use a
# random passphrase for this machine instead of the phrase that opens the locker.
saved="$BLOB_HOME/cloud-passphrase"
umask 077
mkdir -p "$BLOB_HOME"
if [ -s "$saved" ]; then
  BLOB_PASSPHRASE=$(cat "$saved")
elif [ -f "$BLOB_HOME/config.toml" ]; then
  # An earlier version of this script used the phrase on this machine.
  BLOB_PASSPHRASE=$phrase
else
  BLOB_PASSPHRASE=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
  [ "${#BLOB_PASSPHRASE}" -eq 64 ] || fail 'could not create a local passphrase.'
  printf '%s\n' "$BLOB_PASSPHRASE" > "$saved"
fi
export BLOB_PASSPHRASE

if [ ! -f "$ready" ]; then
  if [ ! -f "$BLOB_HOME/config.toml" ]; then
    set -- --backend s3 --bucket "$BLOB_S3_BUCKET" --region "$BLOB_S3_REGION" --prefix "${BLOB_S3_PREFIX:-}"
    [ -z "${BLOB_S3_ENDPOINT:-}" ] || set -- "$@" --endpoint "$BLOB_S3_ENDPOINT"
    printf '%s\n' "$phrase" |
      blob init --recover --phrase-file /dev/stdin "$@" >&2 || fail 'could not open the locker.'
  fi
  # A new machine has no record of earlier revisions, so accept what storage returns.
  blob doctor --trust-storage >&2 || fail 'could not verify the locker.'
  : > "$ready"
fi

blob daemon start >&2 || fail 'could not start the daemon.'
BLOB_TOKEN=$(blob --json connect print | sed -n 's/.*"BLOB_TOKEN":"\([^"]*\)".*/\1/p')
[ -n "$BLOB_TOKEN" ] || fail 'could not create a scoped token.'
export BLOB_TOKEN
exec blob mcp
