"""SQLite-backed, tenant-aware webhook outbox with expiring worker leases."""
import sqlite3


class Outbox:
    def __init__(self, path):
        self.db = sqlite3.connect(path)
        # Avoid journal-file churn on Windows while retaining durable commits.
        self.db.execute('PRAGMA journal_mode=WAL')
        self.db.execute('PRAGMA synchronous=FULL')
        self.db.row_factory = sqlite3.Row
        self.db.execute('''CREATE TABLE IF NOT EXISTS events (
            tenant TEXT, event_id TEXT, state TEXT DEFAULT 'pending',
            attempts INTEGER DEFAULT 0, available_at INTEGER DEFAULT 0,
            lease_until INTEGER DEFAULT 0, PRIMARY KEY (tenant, event_id))''')

    def enqueue(self, tenant, event_id):
        self.db.execute('INSERT OR IGNORE INTO events(tenant,event_id) VALUES (?,?)',
                        (tenant, event_id))
        self.db.commit()

    def claim(self, now, limit=40):
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            rows = self.db.execute('''SELECT * FROM events WHERE
                (state='pending' AND available_at<=?) OR
                (state='inflight' AND lease_until<=?) ORDER BY rowid LIMIT ?''',
                (now, now, limit)).fetchall()
            for row in rows:
                self.db.execute('''UPDATE events SET state='inflight',
                    attempts=attempts+1, lease_until=? WHERE tenant=? AND event_id=?''',
                    (now + 30, row['tenant'], row['event_id']))
        return [dict(row, attempts=row['attempts'] + 1) for row in rows]

    def acknowledge(self, row):
        self.db.execute("UPDATE events SET state='delivered' WHERE event_id=?",
                        (row['event_id'],))
        self.db.commit()

    def retry(self, row, now):
        delay = min(60, 2 ** row['attempts'])
        self.db.execute('''UPDATE events SET state='pending', available_at=?
            WHERE tenant=? AND event_id=?''',
            (now + delay, row['tenant'], row['event_id']))
        self.db.commit()

    def counts(self):
        return dict(self.db.execute('SELECT state,count(*) FROM events GROUP BY state'))

    def close(self):
        self.db.close()
