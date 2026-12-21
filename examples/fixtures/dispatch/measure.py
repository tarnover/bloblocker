"""Count algorithmic work on a fixed dataset; this is not a latency benchmark."""
import json
from dispatch import lookup

records = [{'id': f'job-{i}', 'value': i} for i in range(500)]
records.append({'id': 'job-0', 'value': -1})
requested = [f'job-{i}' for i in reversed(range(500))]
_, visits = lookup(records, requested)
print(json.dumps({'records': len(records), 'requests': len(requested), 'row_visits': visits}))
