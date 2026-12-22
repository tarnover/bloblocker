# blob.locker v0.2.2

Security and data-loss fixes. We recommend upgrading every client of a shared locker.

- Protect local files when an MCP client starts Blob in your home directory or `/`. Files are then unavailable until you add directories to `mcp.allowed_roots`. Tools can never reach the locker's own directory.
- Keep the file versions that unfinished checkpoints pin, even after the history limit. Older clients still prune them.
- List checkpoints even when one saved object is malformed; it is reported as unreadable.
- Leave the permissions of existing folders alone when `blob connect` or `blob get -o` writes a file.
- `blob get -o` accepts a bare file name and no longer replaces an existing file. Add `--force` to replace it.

[Install](https://blob.locker/docs/quickstart/) · [Try a handoff](https://blob.locker/docs/demos/handoff/)
