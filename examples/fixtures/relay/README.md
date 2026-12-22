# Relay: webhook incident lab

A synthetic, offline multi-tenant delivery service. SQLite stores a durable outbox
and merchant receipts. The local receiver models 503s and a response lost after
acceptance. Replay restarts the worker after remote acceptance, before local ack.
Logical time advances automatically. No live merchants or external endpoints.

Operations reports an empty queue, but some merchants are missing order events
and others have received duplicate side effects. Each tenant has its own event ID
space. Do not discard events or disable fault injection to make the replay green.

```
python3 -m unittest -v
python3 incident.py --events 2400
python3 incident.py --events 2400 --no-faults --no-restart
```

Success: every queued (tenant, event_id) reaches the receiver once, despite
transient failure and a worker restart. This is a local fixture, not a benchmark
or a claim of exactly-once delivery to arbitrary remote services.
