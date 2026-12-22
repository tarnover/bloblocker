"""Offline incident replay. Logical time advances; no live endpoints are contacted."""
import argparse
import json
from pathlib import Path
import tempfile
from outbox import Outbox
from delivery import Receiver, SimulatedCrash, deliver_batch


def replay(events=2400, faults=True, restart=True):
    with tempfile.TemporaryDirectory(prefix='relay-replay-') as directory:
        root = Path(directory)
        queue = Outbox(root / 'queue.sqlite')
        receiver = Receiver(root / 'receiver.sqlite', faults)
        tenants = ('north', 'south', 'west')
        for tenant in tenants:
            for i in range(events // 3):
                queue.enqueue(tenant, f'order-{i:04}')
        restarts = 0
        if restart:
            try:
                deliver_batch(queue, receiver, 0, crash_after=5)
            except SimulatedCrash:
                queue.close()
                receiver.close()
                queue = Outbox(root / 'queue.sqlite')
                receiver = Receiver(root / 'receiver.sqlite', faults)
                restarts = 1
        for now in range(30, 6030, 2):
            deliver_batch(queue, receiver, now)
            if queue.counts().get('delivered', 0) == events:
                break
        unique = receiver.db.execute('SELECT count(*) FROM (SELECT DISTINCT tenant,event_id FROM receipts)').fetchone()[0]
        receipts = receiver.db.execute('SELECT count(*) FROM receipts').fetchone()[0]
        per_tenant = dict(receiver.db.execute('SELECT tenant,count(*) FROM (SELECT DISTINCT tenant,event_id FROM receipts) GROUP BY tenant'))
        outcomes = dict(receiver.db.execute('SELECT outcome,count(*) FROM calls GROUP BY outcome'))
        result = {'queued': events, 'queue_marked_delivered': queue.counts().get('delivered', 0),
                  'received_unique': unique, 'missing': events-unique, 'duplicates': receipts-unique,
                  'worker_restarts': restarts, 'per_tenant': per_tenant, 'endpoint_outcomes': outcomes}
        queue.close()
        receiver.close()
        return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--events', type=int, default=2400)
    parser.add_argument('--no-faults', action='store_true')
    parser.add_argument('--no-restart', action='store_true')
    args = parser.parse_args()
    if args.events < 3 or args.events % 3:
        parser.error('--events must be a positive multiple of 3')
    result = replay(args.events, not args.no_faults, not args.no_restart)
    print('RELAY / WEBHOOK INCIDENT REPLAY — LOCAL SIMULATION')
    print(json.dumps(result, indent=2))
    healthy = result['missing'] == result['duplicates'] == 0
    print('HEALTHY — every tenant received every event exactly once' if healthy else 'INCIDENT — queue metrics disagree with merchant receipts')
    raise SystemExit(0 if healthy else 1)
