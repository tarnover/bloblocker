#!/usr/bin/env python3
"""Render the website and Zensical references for GitHub Pages or a custom domain."""
import argparse
import html
import hashlib
from pathlib import Path
import re
import shutil
import struct
from urllib.parse import urlsplit
from site_docs import build_docs, hosted_links
from demo_pages import render_demos

ROOT = Path(__file__).resolve().parent.parent


def https_url(value):
    parsed = urlsplit(value)
    if (parsed.scheme != 'https' or not parsed.netloc or parsed.username or parsed.password
            or parsed.query or parsed.fragment or not re.fullmatch(r'[A-Za-z0-9./:_-]+', value)):
        raise argparse.ArgumentTypeError('Use an HTTPS URL without credentials, a query, or a fragment')
    return value.rstrip('/')


def build(output, repository, site_url, base_path):
    source = ROOT / 'site'
    if output.resolve().is_relative_to(source.resolve()) or source.resolve().is_relative_to(output.resolve()):
        raise ValueError('Output must not contain or replace the source directory')
    if output.exists() and any(output.iterdir()):
        raise ValueError('Output must be empty; choose a new directory or remove the previous generated output')
    if not re.fullmatch(r'/(?:[A-Za-z0-9._-]+/)*', base_path):
        raise ValueError('Base path must start and end with /, using simple path segments')
    if any(part in ('.', '..') for part in base_path.split('/')):
        raise ValueError('Base path cannot contain dot segments')
    site_url = site_url or 'https://blob.locker' + base_path.rstrip('/')
    if site_url and urlsplit(site_url).path.rstrip('/') != base_path.rstrip('/'):
        raise ValueError('Site URL path must match the base path')
    social_image = (source / 'images/social-handoff.png').read_bytes()
    social_version = hashlib.sha256(social_image).hexdigest()[:12]
    social_path = f'images/social-handoff-{social_version}.png'
    social_url = site_url + '/' + social_path
    header = social_image[:24]
    if len(header) != 24 or header[:8] != b'\x89PNG\r\n\x1a\n' or header[12:16] != b'IHDR':
        raise ValueError('Social preview must be a PNG image')
    social_width, social_height = struct.unpack('>II', header[16:24])
    values = {
        'STYLE_VERSION': hashlib.sha256((source / 'site.css').read_bytes()).hexdigest()[:12],
        'REPO_URL': html.escape(repository, quote=True),
        'INSTALL_URL': html.escape((site_url or 'https://blob.locker') + '/install.sh', quote=True),
        'DOCS_BASE': html.escape(repository + '/blob/main', quote=True),
        'BASE_PATH': html.escape(base_path, quote=True),
        'SOCIAL_URL': html.escape(social_url, quote=True),
        'SOCIAL_WIDTH': str(social_width),
        'SOCIAL_HEIGHT': str(social_height),
    }
    output.mkdir(parents=True, exist_ok=True)
    sitemap_urls = []
    for path in sorted(source.rglob('*')):
        relative = path.relative_to(source)
        target = output / relative
        if path.is_dir():
            target.mkdir(parents=True, exist_ok=True)
        elif path.suffix == '.html':
            route = relative.as_posix().removesuffix('index.html') if path.name == 'index.html' else relative.as_posix()
            page_url = (site_url + '/' if site_url else base_path) + route
            page_values = {**values,
                'PAGE_URL': html.escape(page_url, quote=True),
                'CANONICAL': '<link rel="canonical" href="' + html.escape(page_url, quote=True) + '">' if site_url else '',
            }
            content = render_demos(hosted_links(path.read_text(), base_path), base_path)
            for name, value in page_values.items():
                content = content.replace('{{' + name + '}}', value)
            if re.search(r'\{\{[^}]+\}\}', content):
                raise ValueError(f'Unresolved template value in {relative}')
            target.write_text(content)
            if site_url and not re.search(r'<meta\s+name="robots"\s+content="[^"]*noindex', content):
                sitemap_urls.append(page_url)
        elif path.name != 'README.md':
            shutil.copy2(path, target)
    (output / social_path).write_bytes(social_image)
    shutil.copy2(ROOT / 'scripts/install-github-release.sh', output / 'install.sh')
    shutil.copy2(ROOT / 'agent-guide.md', output / 'agent-guide.md')
    skill_output = output / 'skills/blob'
    skill_output.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / 'skills/blob/SKILL.md', skill_output / 'SKILL.md')
    sitemap_urls.extend(build_docs(output, repository, site_url, base_path, social_url, (social_width, social_height)))
    if site_url:
        with (output / 'robots.txt').open('a') as robots:
            robots.write('Sitemap: ' + site_url + '/sitemap.xml\n')
        (output / 'sitemap.xml').write_text('<?xml version="1.0" encoding="UTF-8"?>\n'
            '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
            + ''.join('<url><loc>' + html.escape(url) + '</loc></url>' for url in sitemap_urls)
            + '</urlset>\n')
    print(f'Static site ready: {output}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, default=ROOT / 'dist/site')
    parser.add_argument('--repository-url', type=https_url, default='https://github.com/tarnover/bloblocker')
    parser.add_argument('--site-url', type=https_url)
    parser.add_argument('--base-path', default=None)
    args = parser.parse_args()
    base = args.base_path or (urlsplit(args.site_url).path.rstrip('/') + '/' if args.site_url else '/')
    try:
        build(args.output, args.repository_url, args.site_url or '', base)
    except ValueError as error:
        parser.error(str(error))
