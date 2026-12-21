# blob.locker website

Static HTML, CSS and JavaScript in `site/`, deployed to <https://blob.locker>.
The user guide and prompt recipes live in `site/docs/index.html`, served at `/docs/`.
Its reference pages use Zensical with the Blob theme in `docs-theme/`.
The build renders the existing quickstart, skill, security policy and specs;
edit those originals, not generated copies. Fonts are self-hosted.

## Preview

From the repository root:

```sh
python3 -m pip install -r requirements-docs.txt
preview=$(mktemp -d)
python3 scripts/build-site.py --output "$preview" --site-url https://blob.locker
python3 scripts/check-site.py "$preview"
python3 -m http.server 4173 --bind 127.0.0.1 --directory "$preview"
```

Open `http://127.0.0.1:4173`. Rebuild into a fresh directory after edits; the
builder refuses nonempty output. Serve the generated site, not `site/` directly.
The checker covers nested pages, cross-page anchors, search, metadata and the sitemap.
`zensical.toml` controls reference navigation; `scripts/site_docs.py` maps source
files to hosted pages. The builder stages them in a temporary directory.

## GitHub Pages

In **Settings → Pages**, select **GitHub Actions** and set the custom domain to
`blob.locker`. The `Website` workflow checks pull requests and deploys `main`.
Run it manually after changing the domain. Deployments require the native
installer checks to pass. The builder publishes `scripts/install-github-release.sh`
as `/install.sh`; edit that source rather than keeping a second copy.

| Type | Host | Value |
|---|---|---|
| A | `@` | `185.199.108.153` |
| A | `@` | `185.199.109.153` |
| A | `@` | `185.199.110.153` |
| A | `@` | `185.199.111.153` |
| CNAME | `www` | `tarnover.github.io` |

Preserve unrelated DNS records. Enable **Enforce HTTPS** after GitHub issues the
certificate. See [GitHub's domain setup](https://docs.github.com/en/pages/configuring-a-custom-domain-for-your-github-pages-site/managing-a-custom-domain-for-your-github-pages-site).

## Content and assets

Keep claims aligned with the [quickstart](../QUICKSTART.md), [storage support](../spec/STORAGE.md)
and [verification record](../spec/VERIFICATION.md). The handoff video in
`site/demos/media/` uses real Claude Code and Codex sessions. Its run details record
client versions and capture edits; the full capture and transcript accompany the
48-second cut. Only public output from a disposable sample app is included.
The videos use “Hackers” by Karl Casey @ White Bat Audio; keep the on-screen and
player credits. See [music usage terms](demos/media/CREDITS.txt).

The separate replays use scripted MCP sessions, with no model calls.
Regenerate them after changing the demo runner:

```sh
python3 examples/demos.py run all --record site/demos/records
```

The site build rejects stale records. Players have manual controls and expose
all steps without JavaScript. Live-agent prompts live in `examples/`.

To record a new video, follow the [handoff exercise](../examples/handoff.md).
Keep credentials and recovery phrases out, label edits, and retain the full
capture alongside the short cut.

Provider marks come from [AWS](https://aws.amazon.com/s3/),
[Cloudflare](https://www.cloudflare.com/press/press-kit/),
[DigitalOcean](https://www.digitalocean.com/press/brand),
[Vultr](https://docs.vultr.com/),
[MinIO](https://github.com/minio/minio/blob/master/.github/logo.svg), and
[RustFS](https://rustfs.com/). SVG geometry is preserved and sized for the site;
Cloudflare’s mark and wordmark are stacked; MinIO and RustFS render in white for contrast. Marks remain their owners’ trademarks
and are excluded from this repository’s Apache-2.0 license.
