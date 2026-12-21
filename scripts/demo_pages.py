"""Embed recordings of real agent sessions in the website and walkthroughs."""
from html import escape


def render_demos(content, base_path):
    return content.replace('<!-- recording:handoff -->', recording(base_path))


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
        '<a href="' + media + 'handoff-transcript.txt">Transcript</a>'
        '</figcaption></figure>')
