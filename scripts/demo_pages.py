"""Render accessible walkthroughs from checked-in, reproducible demo results."""
import hashlib
from html import escape
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parent.parent
SCENARIOS = ('handoff', 'worktrees', 'incident')


def player(scenario, base_path):
    if scenario not in SCENARIOS:
        raise ValueError('Unknown demo')
    record = json.loads((ROOT / 'site/demos/records' / f'{scenario}.json').read_text())
    digest = hashlib.sha256((ROOT / 'examples/demos.py').read_bytes()).hexdigest()
    fixture = ROOT / 'examples/fixtures/dispatch'
    fixture_digest = hashlib.sha256(b''.join(path.name.encode() + b'\0' + path.read_bytes()
                                   for path in sorted(fixture.iterdir()) if path.is_file())).hexdigest()
    if (record['schema'] != 'blob.demo/v1' or record['scenario'] != scenario
            or record['runner_sha256'] != digest or record['fixture_sha256'] != fixture_digest
            or not record['steps']):
        raise ValueError('Demo records are stale; rerun examples/demos.py run all --record site/demos/records')
    identifier = 'replay-' + scenario
    steps = ''.join(
        '<li class="replay-step"><p class="replay-actor">' + escape(step['actor'])
        + '</p><h3>' + escape(step['title']) + '</h3><pre>'
        + escape(step['output']) + '</pre><p class="replay-caption">'
        + escape(step['caption']) + '</p></li>' for step in record['steps'])
    return ('<section class="replay" aria-label="Recorded demo" data-replay>'
        '<div class="replay-top"><span class="replay-indicator" aria-hidden="true"></span>'
        '<span>REAL BLOB · SCRIPTED SESSIONS</span><span>' + escape(record['blob_version']) + '</span></div>'
        '<ol class="replay-steps" id="' + identifier + '">' + steps + '</ol>'
        '<div class="replay-controls" hidden>'
        '<button type="button" data-back aria-label="Previous step" aria-controls="' + identifier + '">← Back</button>'
        '<span data-position role="status" aria-live="polite" aria-atomic="true"></span>'
        '<button type="button" data-play aria-controls="' + identifier + '">Play</button>'
        '<button type="button" data-next aria-label="Next step" aria-controls="' + identifier + '">Next →</button>'
        '</div><p class="replay-note">Recorded outputs from an offline fixture. No model calls. '
        '<a href="' + escape(base_path) + 'demos/records/' + scenario + '.json">View run data</a>'
        ' · ' + escape(record['recorded_at'][:10]) + '</p></section>')


def render_demos(content, base_path):
    content = content.replace('<!-- recording:handoff -->', recording(base_path))
    return re.sub(r'<!-- demo:([a-z]+) -->', lambda match: player(match[1], base_path), content)


def recording(base_path):
    media = escape(base_path) + 'demos/media/'
    return ('<figure class="recorded-demo">'
        '<video controls playsinline preload="none" data-default-volume="0.35" width="1280" height="720" '
        'aria-label="Claude Code hands a bug investigation to Codex through Blob" '
        'poster="' + media + 'handoff-poster.webp">'
        '<source src="' + media + 'handoff-demo.mp4" type="video/mp4">'
        '<a href="' + media + 'handoff-demo.mp4">Watch the handoff demo</a></video>'
        '<figcaption><strong>48 seconds · Real agent sessions.</strong> '
        'Selected CLI output, edited for length. '
        '<a href="' + media + 'handoff-full.mp4">Full capture (1:45)</a> · '
        '<a href="' + media + 'handoff-transcript.txt">Transcript</a> · '
        '<a href="' + media + 'handoff-run.json">Run details</a><br>'
        'Music by <a href="https://www.youtube.com/whitebataudio" target="_blank" '
        'rel="noopener noreferrer">Karl Casey @ White Bat Audio</a> — '
        '<a href="https://karlcasey.bandcamp.com/track/hackers" target="_blank" '
        'rel="noopener noreferrer">“Hackers”</a>.'
        '</figcaption></figure>')
