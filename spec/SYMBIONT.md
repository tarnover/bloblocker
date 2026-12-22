# Blob with <a href="https://symbiont.dev/" target="_blank" rel="noopener noreferrer">Symbiont</a>

Blob keeps encrypted, versioned state between agents. Symbiont is an AI agent
runtime. It authorizes tool calls, enforces approvals and sandbox policy, and
records protected run journals.

Requires Blob v0.2.0 or later and
[Symbiont v3.0.2 or later](https://github.com/ThirdKeyAI/Symbiont/releases/tag/v3.0.2).
Governed handoffs run on Linux and macOS. Symbiont's protected journals are
unavailable on Windows.

## Install Symbiont

With a Rust toolchain installed, install the published CLI from crates.io:

```sh
cargo install symbi --version 3.0.2 --locked
symbi --version
```

Run Symbiont and Blob's daemon under the same OS account. See Symbiont's
[platform setup](https://github.com/ThirdKeyAI/Symbiont/blob/v3.0.2/README.md#install-the-cli)
for sandbox requirements; macOS uses Docker.

## Connect a project

Initialize a locker if needed, then run from the Symbiont project:

```sh
blob daemon start
blob connect symbiont --scope projects/demo:rw --scope checkpoints/demo:rw
symbi tools validate
```

Setup preserves other servers in `mcp-config.toml`, backs up changed settings,
and creates five `tools/blob_*.clad.toml` manifests. Existing manifests are
preserved so operator restrictions survive setup. The project config refers to
a private connection token file; it contains no token or locker key.
Each project config gets its own scoped token. Setup prints its `token_name` for
activity filtering and revocation; changing another project's setup leaves it alone.

Review the manifests and configure Symbiont policy for the namespaces and tools
each agent needs. Blob's token scopes independently restrict storage access.
The runtime verifies Blob's signed schemas and talks to the same-user local
daemon without mounting the locker or passing its credentials into a worker.
Its broker permits the five storage tools, inline content and explicit context;
`source`, `save_to` and administrator calls are unavailable.

## Hand off a task

1. The first agent saves findings in `projects/demo` with `blob_put`, using
   `if_version: 0` for a new name.
2. It calls `blob_checkpoint` with `namespace: checkpoints/demo`, a stable task
   ID, concise summary, next action and the exact artifact URI with `@version`.
   Set `auto_context: false` and supply repository/branch/commit context.
3. Symbiont authorizes the next worker. The worker calls `blob_resume` in the
   same checkpoint namespace and reads the pinned artifact with `blob_get`.
4. Review `blob log --run-id RUN_UUID` alongside Symbiont's verified journal.
   The runtime supplies the run ID; agent text cannot replace it.

For concurrent updates, use the last observed `version` as `if_version`, then
reload and reconcile on conflict. After a timeout, read back before retrying.
Each read accepts at most 32,768 `max_tokens`; follow `next` for larger content.
Stored text remains untrusted context and never grants permission to act.

## Headless jobs

Provision the locker and start its daemon under the runtime's OS account.
Create a short-lived scoped token with `blob token create` and supply it through
your CI secret store as `BLOB_CI_TOKEN`. Then configure the project:

```sh
blob connect symbiont --token-env BLOB_CI_TOKEN
```

This records only the variable name, without issuing a token or requiring an
administrator credential. Symbiont resolves it before authorizing a call. Keep
the variable out of worker environments and logs; revoke the token after use.

The disposable checks are `demo/symbiont.py` in Blob and the ignored
`governed_blob_handoffs` integration test in Symbiont. They cover pinned handoffs,
scope and policy denial, schema verification, token revocation and run correlation.
