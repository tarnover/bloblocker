# Working on Blob

Blob is a Rust CLI, local daemon and MCP server, with a Python SDK and a static
website. To **use** Blob in another project, see [the Blob skill](skills/blob/SKILL.md).
This file guides changes to this repository.

## Layout

- `examples/`: runnable user demos and live-agent exercises; check with
  `python3 examples/test_demos.py` and `python3 examples/demos.py run all`.
- `crates/`: CLI, daemon, MCP, storage and encryption implementation.
- `python/`: SDK and tests. `demo/`: CLI/MCP acceptance checks.
- `scripts/install-github-release.sh`: installer source, published as `/install.sh`.
- `packaging/windows/`: MSI source and guided setup; see its README for native checks.
- `site/`: website source; build with `scripts/build-site.py` and validate with
  `scripts/check-site.py`. Build into a fresh temporary directory, not `site/`.
- `docs-theme/` and `zensical.toml`: reference page theme and navigation. Install
  `requirements-docs.txt` before building; edit the original Markdown sources.
- `spec/`: protocols and verification records. `formal/`: models and their evidence.

## Changes and checks

- Keep changes focused and docs/release notes short. Do not publish credentials,
  recovery phrases, private endpoints or personal machine paths.
- Preserve existing lockers and client settings. Back up configuration changes;
  never bypass release signature verification to make installation succeed.
- Keep local resource use low: use `CARGO_BUILD_JOBS=1` and run the relevant crate
  tests for Rust changes. CI runs the full suite.
- For installer changes, run `shellcheck scripts/install-github-release.sh`,
  `python3 scripts/test-signed-release.py` and `python3 scripts/test-setup.py`.
  The Installer workflow checks published binaries on Intel/ARM macOS and Linux.
  Windows CI checks MSI setup, upgrade, repair and uninstall with disposable lockers.
- For website changes, build and check the generated site, then inspect the
  changed layout on desktop and mobile. Keep the hosted installer identical to
  its tested source. Website deployment runs independently on Linux; native
  installer checks run separately when installer files change.
- When changing behavior covered by `formal/`, recheck the relevant model and
  update its `VERIFY.md` evidence. State exactly which checks ran.

## Before every release

- Review `README.md`, `QUICKSTART.md`, `spec/`, `site/`, `agent-guide.md`,
  `skills/blob/SKILL.md` and this `AGENTS.md` against the exact version being
  released. Verify commands, defaults, platform support, tool schemas and links;
  distinguish released behavior from planned work. Update anything stale.
- Update both `Cargo.lock` and `formal/conditional-write/trace/Cargo.lock` when
  changing package versions. Check installer defaults and release notes together.
  Build and validate the site, and run the relevant checks for changed examples and
  setup instructions before tagging. Record the review in the release PR or
  release preparation commit; a version-number replacement alone is not a review.
- Keep the hosted installer's default pinned to a published, verified release.
  Update it after the new signed assets are available, then recheck installation.
  Update the installer commit, checksum and version in `spec/CLOUD-SESSIONS.md` too.
- Pin GitHub Actions to full commit hashes with the version in a comment. Release
  builds must not restore caches.
