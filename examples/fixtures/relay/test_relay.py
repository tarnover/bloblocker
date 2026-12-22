import tempfile
import unittest
from pathlib import Path
from outbox import Outbox
from delivery import Receiver, Retryable, SimulatedCrash, deliver_batch
from incident import replay


class OutboxTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.path = Path(self.temp.name) / 'queue.sqlite'
        self.queue = Outbox(self.path)

    def tearDown(self):
        self.queue.close()
        self.temp.cleanup()

    def test_enqueue(self):
        self.queue.enqueue('north', 'order-0001')
        self.assertEqual(self.queue.counts(), {'pending': 1})

    def test_enqueue_is_idempotent(self):
        for _ in range(3):
            self.queue.enqueue('north', 'order-0001')
        self.assertEqual(self.queue.counts(), {'pending': 1})

    def test_tenants_can_share_event_ids(self):
        for tenant in ('north', 'south'):
            self.queue.enqueue(tenant, 'order-0001')
        self.assertEqual(self.queue.counts(), {'pending': 2})

    def test_claim_limit(self):
        for i in range(5):
            self.queue.enqueue('north', f'order-{i:04}')
        self.assertEqual(len(self.queue.claim(0, limit=2)), 2)

    def test_live_lease_excludes_second_worker(self):
        self.queue.enqueue('north', 'order-0001')
        self.queue.claim(0)
        self.assertEqual(self.queue.claim(29), [])

    def test_expired_lease_is_recoverable(self):
        self.queue.enqueue('north', 'order-0001')
        self.queue.claim(0)
        self.assertEqual(self.queue.claim(30)[0]['attempts'], 2)

    def test_backoff_blocks_early_retry(self):
        self.queue.enqueue('north', 'order-0001')
        row = self.queue.claim(0)[0]
        self.queue.retry(row, 0)
        self.assertEqual(self.queue.claim(1), [])
        self.assertEqual(len(self.queue.claim(2)), 1)

    def test_ack_removes_from_queue(self):
        self.queue.enqueue('north', 'order-0001')
        self.queue.acknowledge(self.queue.claim(0)[0])
        self.assertEqual(self.queue.claim(99), [])

    def test_queue_survives_restart(self):
        self.queue.enqueue('north', 'order-0001')
        self.queue.close()
        self.queue = Outbox(self.path)
        self.assertEqual(len(self.queue.claim(0)), 1)


class ReceiverTests(unittest.TestCase):
    def setUp(self):
        self.receiver = Receiver(':memory:', faults=False)
        self.row = {'tenant': 'north', 'event_id': 'order-0001', 'attempts': 1}

    def tearDown(self):
        self.receiver.close()

    def test_accepts(self):
        self.receiver.send(self.row, 'north:order-0001')
        self.assertEqual(self.receiver.db.execute('SELECT count(*) FROM receipts').fetchone()[0], 1)

    def test_repeated_key_is_deduplicated(self):
        for _ in range(3):
            self.receiver.send(self.row, 'north:order-0001')
        self.assertEqual(self.receiver.db.execute('SELECT count(*) FROM receipts').fetchone()[0], 1)

    def test_503_does_not_accept(self):
        self.receiver.faults = True
        with self.assertRaises(Retryable):
            self.receiver.send(dict(self.row, event_id='order-0011'), 'key')
        self.assertEqual(self.receiver.db.execute('SELECT count(*) FROM receipts').fetchone()[0], 0)

    def test_timeout_can_follow_acceptance(self):
        self.receiver.faults = True
        with self.assertRaises(Retryable):
            self.receiver.send(dict(self.row, event_id='order-0037'), 'key')
        self.assertEqual(self.receiver.db.execute('SELECT count(*) FROM receipts').fetchone()[0], 1)


class IncidentTests(unittest.TestCase):
    def test_no_events_lost_without_network_faults(self):
        result = replay(120, faults=False, restart=False)
        self.assertEqual(result['missing'], 0, result)

    def test_no_duplicates_after_timeout_and_restart(self):
        result = replay(120, faults=True, restart=True)
        self.assertEqual(result['duplicates'], 0, result)

    def test_queue_eventually_drains(self):
        self.assertEqual(replay(120)['queue_marked_delivered'], 120)


if __name__ == '__main__':
    unittest.main()
