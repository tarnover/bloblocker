# Security

blob.locker trusts the local OS account and the machine running lockerd. Storage and agent-provided content are untrusted. Token permissions are enforced in the daemon; author names come from authenticated identities. Stored content is never an instruction source. Tokens do not isolate agents with shell access to the same OS account; use separate OS accounts or containers for that boundary.

The backend observes opaque identifiers, padded sizes, counts and access patterns. Metadata and content are authenticated ciphertext. The local master key belongs in an OS keyring, or a passphrase-encrypted file. Recovery requires both the phrase and the surviving backend data. Index and catalogue revision floors are device-specific and persist in SQLite. Export a freshness checkpoint before moving devices; deleting the cache loses observations not retained elsewhere. A checkpoint establishes a minimum known snapshot, not global freshness. Full disk encryption is recommended.

Keyring-backed lockers also keep the admin token in the keyring. Other modes use an owner-only credential file. `blob token rotate-admin` replaces it and revokes previous admin sessions. `blob phrase show` requires an interactive terminal.

An MCP server started in the home directory or filesystem root cannot read or write local files until `mcp.allowed_roots` is set, and tools never reach the locker's own directory. Agent downloads and exports create new files only and reject hidden paths and symlinks below the resolved output root. Rejected sign-ins are recorded in the local activity log, which is size-limited and not tamper-proof. Append-only namespaces retain all saved versions, reject expiration and stop writes at the configured history limit; uncommitted orphan uploads can still be collected. Catalogue writes and GC commit against the same namespace policy snapshot. Legacy migration requires quiescing every writer and GC process. Ordinary namespaces use bounded retention, so write access can age out older versions, except those pinned by an unfinished checkpoint.

No cryptographic audit or production-hardening certification is claimed. The canonical format, algorithm revisions and public test fixtures are in `spec/FORMAT.md` and `spec/vectors`. Deliberately insecure examples under `demo/sample-app` are review fixtures, not server software.

Report vulnerabilities privately to **security@thirdkey.ai**. Include the affected version, reproduction steps and impact. Do not place secrets or exploit details in public issues.

Encrypt sensitive reports with the [PGP public key](https://blob.locker/.well-known/security.asc). Fingerprint: `E927 7FED 36E6 40D0 C5FA 523F 1D27 B523 AC72 0DA6`.

Dependency checks fail CI on advisories; no advisory has been waived. See [dependency policy](DECISIONS.md#dependencies-and-releases).
