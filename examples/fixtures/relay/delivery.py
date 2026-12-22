"""Delivery worker and a deterministic local merchant endpoint simulator."""
import sqlite3


class Retryable(Exception):
    pass


class SimulatedCrash(Exception):
    pass


class Receiver:
    def __init__(self, path, faults=True):
        self.db = sqlite3.connect(path)
        self.db.execute('PRAGMA journal_mode=WAL')
        self.db.execute('PRAGMA synchronous=FULL')
        self.faults = faults
        self.db.executescript('''
          CREATE TABLE IF NOT EXISTS receipts (
            key TEXT PRIMARY KEY, tenant TEXT, event_id TEXT);
          CREATE TABLE IF NOT EXISTS calls (
            tenant TEXT, event_id TEXT, attempt INTEGER, outcome TEXT);
        ''')

    def send(self, row, key):
        number = int(row['event_id'].split('-')[-1])
        outcome = 'accepted'
        if self.faults and row['attempts'] == 1:
            if number % 37 == 0:
                outcome = 'accepted_then_timeout'
            elif number % 11 == 0:
                outcome = '503'
        with self.db:
            self.db.execute('INSERT INTO calls VALUES (?,?,?,?)',
                (row['tenant'], row['event_id'], row['attempts'], outcome))
            if outcome != '503':
                self.db.execute('INSERT OR IGNORE INTO receipts VALUES (?,?,?)',
                                (key, row['tenant'], row['event_id']))
        if outcome != 'accepted':
            raise Retryable(outcome)

    def close(self):
        self.db.close()


def deliver_batch(outbox, receiver, now, crash_after=None):
    processed = 0
    for row in outbox.claim(now):
        key = f"{row['tenant']}:{row['event_id']}:{row['attempts']}"
        try:
            receiver.send(row, key)
        except Retryable:
            outbox.retry(row, now)
        else:
            processed += 1
            if crash_after == processed:
                raise SimulatedCrash('worker exited after acceptance, before acknowledgment')
            outbox.acknowledge(row)
    return processed
