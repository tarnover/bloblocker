# Performance

## Namespace write coordination

Measured 2026-12-19: `f2df4c5` before, `b58ae28` with queued local writers.
[Raw results](catalogue-writer-performance-results.json) include every sample and
both binary hashes. These are local disk measurements.

p95 pools 96 operations across three trials; throughput is the median trial rate.

### Linux (XFS and tmpfs)

| Objects | Clients | Before p95 (ms) | Queued p95 (ms) | Before / queued writes/s |
|---:|---:|---:|---:|---:|
| 100 | 1 | 1,150.8 | 1,072.2 | 2.37 / 2.42 |
| 100 | 8 | 19,925.3 | 3,950.1 | 1.25 / 2.47 |
| 100 | 32 | 30,610.6 | 13,639.9 | 1.03 / 2.35 |
| 1,000 | 1 | 1,751.5 | 1,421.7 | 2.32 / 1.35 |
| 1,000 | 8 | 28,165.7 | 17,506.8 | 0.93 / 0.86 |
| 1,000 | 32 | 33,344.2 | 26,029.9 | 0.95 / 1.19 |

Peak daemon RSS: **68.8 MiB before, 76.0 MiB queued**.

XFS results are mixed: 1,000-object throughput fell at 1 and 8 clients. One trial
also raised pooled 32-client list p95 from 280 ms to 4,790 ms, and resume from
33 ms to 238 ms. These regressions remain in the raw results.

A separate [tmpfs comparison](catalogue-writer-tmpfs-results.json) isolates
coordination overhead from physical disk persistence. At 1,000 objects:

| Clients | Before / queued writes/s | Before / queued p95 (ms) |
|---:|---:|---:|
| 1 | 261.94 / 267.07 | 4.6 / 4.5 |
| 8 | 141.84 / 290.42 | 137.1 / 27.8 |
| 32 | 92.13 / 286.99 | 333.8 / 103.8 |

Read timings stayed comparable on tmpfs. The queue reduces redundant work, but
these measurements do not establish a general disk or cloud throughput gain.

### macOS (APFS)

User-supplied results from an Apple M2, macOS 27.2.1, APFS, Rust 1.100.1 release
builds: `f2df4c5` before and `dbb1dc4` queued. All 12 trials passed. The same
aggregation above applies; [raw results](catalogue-writer-macos-results.json)
include samples, binary hashes and environment metadata.

| Objects | Clients | Before p95 (ms) | Queued p95 (ms) | Before / queued writes/s |
|---:|---:|---:|---:|---:|
| 100 | 1 | 35.7 | 36.1 | 30.56 / 30.91 |
| 100 | 8 | 1,816.4 | 284.9 | 14.11 / 30.51 |
| 100 | 32 | 7,638.9 | 987.9 | 4.10 / 30.61 |
| 1,000 | 1 | 43.9 | 41.1 | 25.12 / 26.13 |
| 1,000 | 8 | 2,180.6 | 342.8 | 12.77 / 24.49 |
| 1,000 | 32 | 7,341.6 | 1,215.1 | 4.30 / 25.46 |

At 32 clients, write throughput improved **7.5× at 100 objects** and **5.9× at
1,000 objects**. Single-client writes held steady or improved slightly. Read
results were mixed, with median throughput up to 8% lower. Maximum final daemon
RSS across trials was **80.1 MiB before, 75.5 MiB queued**; these are not peak values.
The Linux write regressions did not recur here. The earlier single-client slowdown
reported in [#8](https://github.com/tarnover/bloblocker/issues/8) predates the queue;
see the initialization investigation below.

### Implications

The queue prevents writers in one daemon from invalidating each other’s snapshots.
Reads and other namespaces remain independent. Cross-device CAS, revision checks,
GC barriers and fsync remain enforced. An uncontended update still uses
[4 GET + 3 PUT](catalogue-request-results.json); catalogue bytes grow with namespace
size. Batching publication and paged catalogues are the next optimization candidates.

## Initialization and write costs

`114697d` creates fresh format-2 lockers directly, batches local key receipts/pins,
and prepares empty catalogue roots concurrently. Existing locker migration and
ordinary write ordering are unchanged.

Linux/XFS, three alternating trials against `bfb6ac3`: median initialization fell
**46%, from 5.50 s to 2.99 s**. Each trial includes eight repeat writes, one-reference
checkpoints and resumes. The table pools samples; disk timing varied substantially.
[Raw results](initialization-performance-results.json) include all trials and profiles;
[the local profiler](../demo/profile_local.py) reproduces the disk workload.

| Operation | Before / direct median (ms) | Before / direct p95 (ms) |
|---|---:|---:|
| Initialize | 5,501.6 / 2,987.5 | 5,541.2 / 4,432.6 |
| Repeat 4 KiB write | 325.7 / 305.8 | 2,537.5 / 1,258.8 |
| Checkpoint | 841.7 / 350.5 | 2,905.0 / 1,122.7 |
| Resume | 44.4 / 44.7 | 110.3 / 248.9 |

The sync profile counted **36 → 19 SQLite syncs during initialization**. Ordinary
updates still use eight syncs, versus six before format 2: the additional pair
persists the catalogue root. This cost remains part of the current publication
protocol. Read-tail variation remained; this is an initialization improvement.

On tmpfs, 1,000-object write throughput stayed within 1% at 1, 8 and 32 clients;
workflow and artifact checks passed. The native macOS retest below confirms
remaining single-client overhead in [#8](https://github.com/tarnover/bloblocker/issues/8).

### Signed macOS rc.3 retest

Apple M2, macOS 27.2.1, APFS, Python 3.12.16; signed rc.2 and rc.3 downloads,
alternating order, disposable file-key lockers. All 62 trials passed correctness
checks. Eight workflow trials per binary; median / p95 in milliseconds:

| Operation | rc.2 | rc.3 |
|---|---:|---:|
| Initialize | 230.2 / 286.7 | 288.0 / 301.4 |
| Repeat 4 KiB write | 20.05 / 22.0 | 29.95 / 69.6 |
| Checkpoint | 38.35 / 40.0 | 48.15 / 53.0 |

The small-sample p95 is the slowest trial. The 69.6 ms write outlier did not recur
in the separate 24-sample profile. At 1,000 objects and 32 clients, rc.3 sustained
26.09 writes/s with 1,154.92 ms p95; the pre-queue baseline was 4.30 writes/s.
Concurrent gains held, while single-client writes/checkpoints remain about
10 ms slower than rc.2. These results do not isolate the cause.
[Full results and binary hashes](https://github.com/tarnover/bloblocker/issues/8#issuecomment-7881508968).

## Method

Linux x86_64, Ryzen 9 7900X, XFS; Rust 1.100.1 release builds. macOS hardware
and build details are listed above. Fresh disposable lockers contain 100 or 1,000
distinct 4 KiB objects. Each trial uses two daemon threads, persistent authenticated
IPC and 32-operation bursts at 1, 8 and 32 clients.
Writers update different objects with `if_version`; reads verify versions/content.
List and resume timings are included in the raw results.

Untimed Linux fixtures are built on tmpfs, stopped, copied to XFS and restarted
before warming reads. macOS uses APFS for fixtures and measurements. Binary order
alternates. No benchmark compiler or model checker runs during timing. These short
desktop trials do not establish cloud or sustained throughput.

## Run on macOS

Use Python 3.11+ and a native release build from the repository:

```sh
git pull --ff-only
CARGO_BUILD_JOBS=1 cargo build --release --locked -p blob-cli
mkdir -p /tmp/blob-benchmark
python3 demo/benchmark_catalogues.py \
  --binary current="$PWD/target/release/blob" \
  --runs 3 --temp-dir /tmp/blob-benchmark \
  --output /tmp/blob-performance.json
```

This uses disposable lockers. macOS reports final RSS; Linux reports peak RSS.
On Linux, choose `--temp-dir` on the disk being measured (`/tmp` is often RAM).
For a before/after comparison, pass two `--binary LABEL=/path/to/blob` arguments.

## Earlier measurements

[Catalogue vs rc.2](catalogue-performance-results.json),
[AWS/R2](performance-results.json) and [DigitalOcean/Vultr](provider-performance-results.json).
The cloud results predate catalogue format 2 and use a different workload.
