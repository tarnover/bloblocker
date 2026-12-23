#!/usr/bin/env python3
"""Check generated HTML, local links, tab wiring and self-hosted assets."""
from html.parser import HTMLParser
from datetime import datetime, timezone
from pathlib import Path
import json
import re
import sys
import struct
from xml.etree import ElementTree
from urllib.parse import unquote, urlsplit


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.ids, self.links, self.controls, self.canonical = set(), [], [], ''
        self.h1 = 0
        self.title = ''
        self._in_title = False
        self.metadata, self.structured_data = {}, []
        self._jsonld = None
        self.feed(path.read_text())

    def handle_starttag(self, tag, attributes):
        attrs = dict(attributes)
        if tag == 'title':
            self._in_title = True
        if tag == 'meta':
            key = attrs.get('property') or attrs.get('name')
            if key:
                self.metadata[key] = attrs.get('content', '')
        if tag == 'script' and attrs.get('type') == 'application/ld+json':
            self._jsonld = ''
        if attrs.get('id'):
            assert attrs['id'] not in self.ids, f'Duplicate id: {attrs["id"]}'
            self.ids.add(attrs['id'])
        if tag == 'h1':
            self.h1 += 1
        if tag == 'img':
            assert 'alt' in attrs, 'Image missing alternative text'
        if tag == 'link' and attrs.get('rel') == 'canonical':
            self.canonical = attrs['href']
        for name in ('src', 'href', 'poster'):
            if name in attrs:
                self.links.append(attrs[name])
        if attrs.get('srcset'):
            self.links.extend(item.strip().split()[0] for item in attrs['srcset'].split(','))
        for name in ('aria-controls', 'aria-labelledby', 'data-copy-target'):
            self.controls.extend(attrs.get(name, '').split())

    def handle_data(self, data):
        if self._in_title:
            self.title += data
        if self._jsonld is not None:
            self._jsonld += data

    def handle_endtag(self, tag):
        if tag == 'title':
            self._in_title = False
        if tag == 'script' and self._jsonld is not None:
            self.structured_data.append(json.loads(self._jsonld))
            self._jsonld = None


def check_metadata(root, page, base, schema_type):
    meta = page.metadata
    assert page.title.strip(), 'Missing page title'
    assert page.canonical, 'Missing canonical URL'
    required = ('description', 'keywords', 'author', 'robots', 'og:title',
                'og:description', 'og:type', 'og:site_name', 'og:url', 'og:image',
                'og:image:type', 'og:image:width', 'og:image:height', 'og:image:alt',
                'twitter:card', 'twitter:title', 'twitter:description',
                'twitter:image', 'twitter:image:alt')
    assert all(meta.get(key) for key in required), 'Missing search or social metadata'
    if page.canonical:
        assert meta['og:url'] == page.canonical, 'Share URL differs from canonical URL'
        assert urlsplit(meta['og:image']).scheme == 'https', 'Share image requires HTTPS'
    assert meta['twitter:card'] == 'summary_large_image', 'Expected large social preview'
    assert meta['og:title'] == meta['twitter:title'], 'Conflicting share titles'
    assert meta['description'] == meta['og:description'] == meta['twitter:description'], 'Conflicting descriptions'
    assert meta['og:image'] == meta['twitter:image'], 'Conflicting share images'
    image = urlsplit(meta['og:image'])
    assert image.netloc == urlsplit(meta['og:url']).netloc, 'Share image must use the site host'
    path = unquote(image.path)
    assert path.startswith(base), 'Share image outside site base path'
    target = root / path[len(base):]
    assert target.resolve().is_relative_to(root.resolve()), 'Share image path escapes site'
    assert target.is_file(), 'Share image is missing'
    with target.open('rb') as stream:
        header = stream.read(24)
    assert header[:8] == b'\x89PNG\r\n\x1a\n' and meta['og:image:type'] == 'image/png', 'Expected PNG share image'
    dimensions = struct.unpack('>II', header[16:24])
    assert dimensions == (int(meta['og:image:width']), int(meta['og:image:height'])), 'Share image dimensions disagree'
    assert dimensions[0] >= 600 and dimensions[1] >= 315, 'Share image too small'
    assert target.stat().st_size < 1024 * 1024, "Share image exceeds Signal's 1 MiB download limit"
    assert len(page.structured_data) == 1, 'Expected page structured data'
    schema = page.structured_data[0]
    assert schema['@context'] == 'https://schema.org' and schema['@type'] == schema_type, 'Invalid page schema'
    assert schema['url'] == meta['og:url'] and schema['image'] == meta['og:image'], 'Structured data URLs disagree'
    assert schema['description'] == meta['description'], 'Structured description disagrees'


def check(root):
    root = root.resolve()
    pages = {p.relative_to(root).as_posix(): Page(p) for p in root.rglob('*.html')}
    assert 'index.html' in pages and '404.html' in pages, 'Missing entry or error page'
    assert 'docs/index.html' in pages, 'Missing documentation'
    base = urlsplit(pages['index.html'].canonical or pages['index.html'].metadata['og:url']).path
    for name, page in pages.items():
        assert page.h1 == 1, f'{name}: expected one primary heading'
        assert all(control in page.ids for control in page.controls), f'{name}: broken control reference'
        text = (root / name).read_text()
        assert '{{' not in text and 'ph-link' not in text, f'{name}: unfinished template'
        for link in page.links:
            assert link != '#', f'{name}: empty destination'
            parsed = urlsplit(link)
            if parsed.scheme or parsed.netloc:
                assert parsed.scheme in ('https', 'mailto'), f'{name}: unsupported external URL'
                continue
            path = unquote(parsed.path)
            if path.startswith('/'):
                assert path.startswith(base), f'{name}: asset outside Pages base path: {path}'
                target = root / path[len(base):]
            else:
                target = (root / name).parent / path if path else root / name
            if target.is_dir():
                target /= 'index.html'
            assert target.resolve().is_relative_to(root.resolve()), f'{name}: path escapes website'
            assert target.is_file(), f'{name}: missing {link}'
            if parsed.fragment:
                linked_page = pages.get(target.resolve().relative_to(root).as_posix())
                assert linked_page and parsed.fragment in linked_page.ids, f'{name}: missing anchor {link}'
        if 'noindex' not in page.metadata.get('robots', ''):
            schema_type = 'SoftwareApplication' if name == 'index.html' else 'TechArticle'
            check_metadata(root, page, base, schema_type)
            route = name.removesuffix('index.html') if Path(name).name == 'index.html' else name
            expected_url = pages['index.html'].metadata['og:url'] + route
            assert page.metadata['og:url'] == expected_url, f'{name}: incorrect page URL'
            if page.canonical:
                assert page.canonical == expected_url, f'{name}: incorrect canonical URL'
    installer = Path(__file__).resolve().parent / 'install-github-release.sh'
    assert (root / 'install.sh').read_bytes() == installer.read_bytes(), 'Hosted installer differs from tested source'
    guide = Path(__file__).resolve().parent.parent / 'agent-guide.md'
    assert (root / 'agent-guide.md').read_bytes() == guide.read_bytes(), 'Hosted agent guide differs from repository source'
    skill = guide.parent / 'skills/blob/SKILL.md'
    assert (root / 'skills/blob/SKILL.md').read_bytes() == skill.read_bytes(), 'Hosted skill differs from bundled skill'
    public_pages = [p for p in pages.values() if 'noindex' not in p.metadata.get('robots', '')]
    assert len({p.title for p in public_pages}) == len(public_pages), 'Duplicate page titles'
    assert len({p.metadata['description'] for p in public_pages}) == len(public_pages), 'Duplicate page descriptions'
    robots = (root / 'robots.txt').read_text()
    assert 'User-agent: *' in robots and 'Allow: /' in robots, 'Missing crawler policy'
    if pages['index.html'].canonical:
        assert 'Sitemap: ' + pages['index.html'].canonical + 'sitemap.xml' in robots, 'Incorrect sitemap URL'
        assert (root / 'sitemap.xml').is_file(), 'Sitemap is missing'
        sitemap = ElementTree.parse(root / 'sitemap.xml')
        urls = [entry.text for entry in sitemap.findall('.//{http://www.sitemaps.org/schemas/sitemap/0.9}loc')]
        expected = {p.canonical for p in pages.values() if 'noindex' not in p.metadata.get('robots', '')}
        assert set(urls) == expected and len(urls) == len(expected), 'Sitemap must include every public page exactly once'
    security = (root / '.well-known/security.txt').read_text()
    fields = dict(line.split(': ', 1) for line in security.splitlines() if line and not line.startswith('#'))
    assert fields['Contact'].startswith('mailto:'), 'Missing security contact'
    assert fields['Canonical'].startswith('https://') and fields['Canonical'].endswith('/.well-known/security.txt'), 'Invalid security.txt canonical URL'
    assert fields['Policy'].startswith('https://'), 'Missing security policy'
    assert datetime.fromisoformat(fields['Expires'].replace('Z', '+00:00')) > datetime.now(timezone.utc), 'Renew expired security.txt'
    assert 'noindex' in pages['404.html'].metadata.get('robots', ''), '404 must not be indexed'
    references = {name for name in pages if name.startswith('docs/') and name != 'docs/index.html'}
    assert references, 'Missing reference pages'
    search = json.loads((root / 'docs/search.json').read_text())
    indexed = {item['location'].split('#')[0].rstrip('/') + '/index.html' for item in search['items']}
    assert {name.removeprefix('docs/') for name in references} <= indexed, 'Search index omits reference pages'
    assert 'fonts.googleapis.com' not in ''.join((root / name).read_text() for name in references), 'Docs fonts must be self-hosted'
    for css in root.rglob('*.css'):
        for url in re.findall(r'url\(["\']?([^\)"\']+)', css.read_text()):
            if url.startswith(('data:', 'https:', '#')):
                continue
            assert (css.parent / url).is_file(), f'Missing CSS asset {url}'
    print(f'PASS: {len(pages)} pages, links, assets, social metadata, robots.txt and security.txt')


if __name__ == '__main__':
    check(Path(sys.argv[1] if len(sys.argv) > 1 else 'dist/site'))
