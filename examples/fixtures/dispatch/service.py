"""Synthetic incident probes. No network requests or production changes."""
import argparse
import json
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('probe', choices=['database', 'upstream', 'health'])
args = parser.parse_args()
root = Path(__file__).resolve().parent
config = json.loads((root / 'service.json').read_text())
if args.probe == 'database':
    result = {'probe': 'database', 'ok': config['fixture_database_ok']}
elif args.probe == 'upstream':
    result = {'probe': 'upstream', 'ok': config['fixture_upstream_ok'],
              'latency_ms': config['fixture_upstream_latency_ms']}
else:
    ok = (config['fixture_database_ok'] and config['fixture_upstream_ok']
          and config['request_timeout_ms'] >= config['fixture_upstream_latency_ms'])
    result = {'probe': 'health', 'ok': ok, 'request_timeout_ms': config['request_timeout_ms']}
with (root / 'probes.jsonl').open('a') as log:
    log.write(json.dumps(result) + '\n')
print(json.dumps(result))
raise SystemExit(0 if result['ok'] else 1)
