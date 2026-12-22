# Design decisions

## Architecture

One `blob` executable provides the CLI, local daemon and stdio MCP server.
The Python SDK uses the same daemon. Linux and macOS use Unix sockets; Windows
has an SDK client but no daemon.

The daemon owns keys, enforces tokens and encrypts records for local or
S3-compatible storage. This release has no hosted service, semantic search,
offline synchronization or key rotation.

## Storage and concurrency

- Writes upload immutable versions and heads, then conditionally replace the
  namespace catalogue. `if_version` rejects stale updates; losing uploads become
  orphans. The catalogue defines membership and the policy used by each write.
- Local writes use file locks, fsync and atomic rename. S3 uses conditional
  requests; initialization rejects backends that ignore them.
- Tombstones retain version numbers after purge. GC advances the catalogue before
  deleting unreferenced files; writers retry with fresh upload IDs. Deleted history
  is pruned after 30 days, with a one-hour grace period for orphan files.
- Device-local revision floors reject older accepted metadata. A separately
  retained freshness checkpoint can seed another device; it does not prove
  global freshness.
- Batch validation shares fresh namespace metadata, reads up to eight heads
  concurrently and uses per-object locks with short SQLite transactions.
  Batches are not atomic snapshots across objects.
- Unfinished checkpoints keep their pinned versions past `max_versions`, but do
  not extend permissions or prevent deletion and expiry. If pins cannot be read,
  pruning waits. Writes trim history at every tenth of the limit; GC trims the rest.

## Keys and access

The [format reference](spec/FORMAT.md) defines the library-based encryption suite,
encoding and test vectors. Format or suite changes require a new version and vectors.

Keys use native OS storage or a passphrase-encrypted fallback. Key-store identifiers
remain stable across upgrades. Audit logs omit plaintext names, paths and content.
Revocation is checked on each request and at most every 250 ms on idle connections.

MCP file access stays within configured roots, including symlink resolution.
CLI import/export uses explicit paths. See [security](SECURITY.md).

MCP tool input schemas are SchemaPin-signed so clients that enforce it, such as
Symbiont, can verify them. The key is published at
`/.well-known/schemapin.json`; see [schema signatures](spec/MCP.md#schema-signatures).

## Dependencies and releases

`Cargo.toml` pins direct dependencies and the minimum Rust version; `Cargo.lock`
pins the resolved graph. CI runs `cargo deny check` and `cargo audit` without
advisory waivers.

Linux binaries target glibc 2.28. Releases test native archives and sign their
checksum manifest with Cosign. See [signing](spec/SIGNED-RELEASES.md) and
[acceptance](spec/ACCEPTANCE.md).
