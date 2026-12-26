"""Build hosted references from the repository's existing Markdown sources."""
import json
import os
import posixpath
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit
from demo_pages import render_demos

ROOT = Path(__file__).resolve().parent.parent
PAGES = {
    'examples/README.md': ('demos', 'Demos', 'Use your installed Blob locker and real connected agents to resolve a webhook incident, compare Git worktrees, or continue an incident investigation.'),
    'examples/handoff.md': ('demos/handoff', 'Resolve a webhook incident', 'Watch a fresh session recover 2,400 webhook events using pinned Blob findings, then try the same handoff with your own coding agents.'),
    'examples/worktrees.md': ('demos/worktrees', 'Compare work across branches', 'Use Blob to collect test evidence from two Git worktrees, choose a passing proposal, and verify the merged result.'),
    'examples/incident.md': ('demos/incident', 'Hand over an incident', 'Continue an offline incident investigation from a Blob checkpoint, avoid repeating checks, and inspect the saved resolution.'),
    'agent-guide.md': ('agents', 'Agent guide', 'Connect AI agents to Blob, use its five MCP tools, and hand off versioned files and task checkpoints safely.'),
    'QUICKSTART.md': ('quickstart', 'Setup & connections', 'Install Blob, connect your apps, and carry a first note or task handoff into another session.'),
    'spec/SYMBIONT.md': ('symbiont', 'Pair with Symbiont', 'Share encrypted task state through Symbiont policies, scoped Blob tokens, pinned handoffs and correlated run journals.'),
    'spec/INSPECTION.md': ('inspection', 'Inspect saved work', 'Inspect local agent activity, compare retained Blob versions and apply configured retention without an AI agent.'),
    'spec/STORAGE.md': ('storage', 'Storage & recovery', 'Choose local or S3-compatible storage, connect another machine, and recover your locker.'),
    'spec/CLOUD-SESSIONS.md': ('cloud-sessions', 'Cloud coding sessions', 'Run Blob inside Claude Code on the web with a dedicated S3 locker, so cloud sessions can save and resume work.'),
    'skills/blob/SKILL.md': ('agent-skill', 'Agent skill', 'The Blob workflow for saving findings, checkpointing tasks, and resuming work across agents.'),
    'spec/MCP.md': ('mcp', 'MCP tools', 'The five Blob MCP tools, their inputs and outputs, version checks, and task checkpoint format.'),
    'spec/FORMAT.md': ('format', 'Storage format', 'Blob storage records, catalogue layout, version identifiers, and interoperability details.'),
    'spec/PERFORMANCE.md': ('performance', 'Performance', 'Measured Blob performance, provider benchmarks, and commands to reproduce the results.'),
    'spec/SIGNED-RELEASES.md': ('signed-releases', 'Signed releases', 'Install signed Blob releases on Linux, macOS, and Windows, and verify downloaded artifacts.'),
    'SECURITY.md': ('security', 'Security & privacy', 'Blob trust boundaries, data privacy, and how to report a security issue privately.'),
    'spec/VERIFICATION.md': ('verification', 'Verification', 'Release validation, storage conformance, native platform checks, and their limitations.'),
}


def hosted_links(content, base_path):
    """Point the hand-written landing pages at hosted references."""
    for source, (slug, _, _) in PAGES.items():
        content = content.replace('{{DOCS_BASE}}/' + source, base_path + 'docs/' + slug + '/')
    # Internal navigation stays in the current tab.
    return re.sub(r'(<a\b[^>]*href="' + re.escape(base_path) + r'docs/[^"\n]*") target="_blank" rel="noopener noreferrer"', r'\1', content)


def markdown_links(text, source, repository, base_path):
    def replace(match):
        label, destination = match.groups()
        parsed = urlsplit(destination)
        if parsed.scheme or parsed.netloc or not parsed.path:
            if destination.startswith('https://blob.locker/docs/'):
                destination = base_path + destination.removeprefix('https://blob.locker/')
            return f'[{label}]({destination})'
        target = (ROOT / source).parent.joinpath(parsed.path).resolve()
        if not target.is_relative_to(ROOT) or not target.is_file():
            raise ValueError(f'{source}: missing documentation target {destination}')
        relative = target.relative_to(ROOT).as_posix()
        if relative in PAGES:
            destination = posixpath.relpath(PAGES[relative][0] + '.md',
                                           posixpath.dirname(PAGES[source][0]) or '.')
        else:
            destination = repository + '/blob/main/' + relative
        if parsed.fragment:
            destination += '#' + parsed.fragment
        return f'[{label}]({destination})'
    return re.sub(r'\[([^\]\n]+)\]\(([^\s)]+)\)', replace, text)


def build_docs(output, repository, site_url, base_path, social_url, social_size):
    if shutil.which('zensical') is None:
        raise ValueError('Install the docs builder first: python3 -m pip install -r requirements-docs.txt')
    with tempfile.TemporaryDirectory(prefix='blob-docs-') as directory:
        stage = Path(directory)
        docs = stage / 'docs'
        docs.mkdir()
        shutil.copytree(ROOT / 'docs-theme', stage / 'docs-theme')
        for folder in ('stylesheets', 'javascripts'):
            shutil.copytree(ROOT / 'docs-theme' / folder, docs / folder)
        shutil.copy2(ROOT / 'site/demos.css', docs / 'stylesheets/demos.css')
        shutil.copy2(ROOT / 'site/demos.js', docs / 'javascripts/demos.js')
        shutil.copytree(ROOT / 'site/fonts', docs / 'fonts')
        (docs / 'assets').mkdir()
        for name, original in [('blob-icon.png', 'icon-180.png'), ('blob-favicon.png', 'icon-32.png')]:
            shutil.copy2(ROOT / 'site/images' / original, docs / 'assets' / name)
        for source, (slug, title, description) in PAGES.items():
            content = (ROOT / source).read_text()
            content = re.sub(r'\A---\n.*?\n---\n', '', content, count=1, flags=re.S)
            content = markdown_links(content, source, repository, base_path)
            content = render_demos(content, base_path)
            metadata = {'title': title, 'description': description, 'source_path': source}
            frontmatter = '\n'.join(f'{key}: {json.dumps(value)}' for key, value in metadata.items())
            target = docs / f'{slug}.md'
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text('---\n' + frontmatter + '\n---\n\n' + content)
        config = (ROOT / 'zensical.toml').read_text()
        replacements = {
            'site_url': site_url + '/docs/',
            'repo_url': repository,
            'repo_name': urlsplit(repository).path.strip('/'),
            'homepage': base_path,
            'guide_url': base_path + 'docs/',
            'social_url': social_url,
            'social_width': social_size[0], 'social_height': social_size[1],
        }
        for key, value in replacements.items():
            config = re.sub(r'^' + key + r' = .+$', lambda _: key + ' = ' + json.dumps(value), config, flags=re.M)
        config = config.replace('"/docs/"', json.dumps(base_path + 'docs/'))
        config = config.replace('{"blob.locker" = "/"}', '{"blob.locker" = ' + json.dumps(base_path) + '}')
        config = config.replace('link = "https://github.com/tarnover/bloblocker"', 'link = ' + json.dumps(repository))
        config = config.replace('link = "https://blob.locker"', 'link = ' + json.dumps(site_url))
        (stage / 'zensical.toml').write_text(config)
        # Zensical is Rust-backed; keep the build small on shared developer machines.
        subprocess.run(['zensical', 'build', '--strict', '--clean'], cwd=stage, check=True,
                       env={**os.environ, 'RAYON_NUM_THREADS': '1'})
        rendered = stage / 'dist/docs'
        for extra in ('404.html', 'sitemap.xml', 'sitemap.xml.gz'):
            (rendered / extra).unlink(missing_ok=True)
        shutil.copytree(rendered, output / 'docs', dirs_exist_ok=True)
    return [site_url + '/docs/' + slug + '/'
            for slug, _, _ in PAGES.values()]
