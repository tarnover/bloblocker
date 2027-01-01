# Storage publication and retries

Bounded TLA+ checks and real-code traces using **formal-proofs 0.5.14** and
TLC 1.7.4. One model covers legacy heads and catalogue roots; the three
`Catalogue*.tla` wrappers select bounds without duplicating the protocol.

## Promises

| Rule | Promise |
|---|---|
| `ConditionalCommit` | A guarded write commits only at its expected object version. |
| `OneWinner` | Only one attempt consumes that version for that object. |
| `ReferencesExist` | GC never removes a file referenced by the committed catalogue. |
| `CommittedReachable`, `AcknowledgedReachable` | Published and acknowledged payloads remain reachable within the modeled retention window. |
| `AcceptedRevisionsMonotonic` | Normal reads and delayed replies never lower the accepted metadata revision. |

The concurrency tests check selected races; this model enumerates bounded
interleavings of snapshot reads, two immutable uploads, root CAS, application
retries, SDK retries, lost replies, GC and a delayed metadata observation.
The catalogue extension preserves the original conditional-write promises.

## Mapping and assumptions

| Implementation | Model |
|---|---|
| `Engine::namespace_writer` before the snapshot | Local queueing precedes `Read`; competing engines remain independent writers |
| `Engine::write`, `write_catalogue` version guard | `Read`, `Upload`, `Reject` |
| Catalogue payload and head uploads | Separate `Upload` and `HeadUpload` steps |
| Mutable head CAS / catalogue root CAS | `Commit`, `Conflict`; root identity is separate from object version |
| Catalogue contention retry | `ApplicationRetry`; retains expected version and uploads fresh IDs |
| SDK HTTP attempt | `BeforeFailure`, `Retry`, `Commit`, `LoseReply`, `Exhausted`; repeats original bytes and guard |
| `gc_catalogues` snapshot and two listings | `GcRead`, `GcList`; candidate set includes concurrent uploads |
| GC root CAS and each deletion | `GcBarrier`, `GcConflict`, `GcDelete`, `GcFinish` |
| `observe_revision` transaction and delayed response | Monotonic `floor`; one independently delayed `ObservationRead`/`ObservationAccept` |
| Successful write or cancelled/failed caller | `Reply` or `Stop`; storage effects survive lost replies |

Assumptions: authenticated snapshots, distinct file IDs/record identities,
linearizable backend conditional writes, and durable local transactions. CAS
identity advances on **every** catalogue replacement, including GC. The model
abstracts bytes, cryptography, SQLite and the filesystem; it does not verify them.
It assumes existing namespaces and retained history sufficient for these writes.
GC eligibility ignores age, allowing more interleavings than the one-hour grace.
Ordinary writes in one Engine now hold a per-namespace guard before taking their
snapshot. Waiting changes no modeled storage state. The model retains
cross-engine and GC interleavings within its bounds; local queueing only removes
schedules. Policy changes remain outside the model.
It does not prove queue fairness or performance. Rust tests cover cancellation,
independent namespace/read progress, fresh snapshots and cross-engine conflicts.

## macOS local publication

The key lock still covers the ETag check, same-directory replacement and
directory sync. The replacement remains the visible `Upload`, `HeadUpload`
or `Commit`. On supported devices `F_BARRIERFSYNC` orders the temporary file
before the rename. A successful reply requires `F_FULLFSYNC` on the directory,
which also drains those earlier writes on the same device. Unsupported
barriers retain the two original syncs. A file error can stop before rename.
A directory flush error after rename can leave the replacement visible
without a successful reply, as with a lost reply. No retry or publication
step changes. TLC assumes durable storage and does not simulate power loss
or check the device's implementation of [Darwin fcntl(2)](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/man/man2/fcntl.2#L206-L244).

On Apple M2, macOS 27.2.1, APFS and Rust 1.100.1, all four configurations
matched the state counts below and all 17 model faults fired. Both Rust fault
patches failed their target tests and passed after restoration. All 27 traces
replayed (8 local, 8 MinIO, 8 RustFS, 3 catalogue). Removing Upload, Retry
on either server, or HeadUpload caused rejection in each case.

Run `cargo test --locked -p blob-fs` on macOS for the replacement, unsupported
barrier, I/O error and final flush tests. In a disposable copy, replacing
`flush(&dir)` in `persist_with` with `let _ = flush(&dir); Ok(())` failed
`rename_between_barrier_and_flush_does_not_mask_flush_failure`. Restoring
error propagation passed. These tests inject errors without cutting power.

## Windows mapping and verification

On local NTFS, acquiring the per-key file lock waits without changing model
state. Case aliases share a lock and mismatched existing names are rejected.
A read under that lock supplies the current ETag for `condition`. A stale
version is `Reject` or `Conflict`. The successful same-directory replacement
while holding the lock is `Commit`. On Windows errors 5 or 32, `Local::put`
retains the lock and the same synced temporary file for up to five retries
after waits of 1, 2, 4, 8 and 16 ms. Failed attempts leave the target unchanged,
so they add no model transition. Exhaustion returns the final error. An
interrupted caller after publication can miss the reply. Deletion holds the
same lock through `GcDelete`. Pipe connection retries precede dispatch.
Directory metadata durability on power loss is outside this claim.

For the Windows replacement change in #20, TLC 1.7.4 reproduced all four
state counts and depths below. Native tests cover a reader released on the
first retry and a persistent denial that preserves the old bytes and ETag.
After a later successful replacement, the stale ETag still fails its guard.

Windows 11 x64 26200.8875, AMD Ryzen AI 9 HX 370, NTFS, Rust 1.100.1 MSVC,
source `a8fcc82da568066f98245ae2fa3b58028c94af6e`, release blob.exe SHA-256
`2c18328b79489cb0ab53f821225717d792f4f2559d9bcc04a226f3f1f8efffae`.
The trace binaries were separate locked debug builds. All four configurations
matched the state counts below. All 17 model fault probes fired. In a disposable
copy, both real-code faults failed the corresponding regression tests and
both passed after restoration. Local (8), MinIO (8), RustFS 1.0.7 (8) and
catalogue (3) harness runs exited successfully. All logs replayed with TLC
1.7.4 and formal-proofs 0.5.14, using a native Windows temp path for the Java
library option. Removing Upload, Retry (both servers) or HeadUpload caused
the expected rejection. The source hash was reviewed against the lock,
comparison and publication changes. See [native checks](../../spec/ACCEPTANCE.md).

### Unchanged SQLite observations

In `a8fcc82`, an exact authenticated revision and identity match, or an
unchanged legacy version, can complete at a single WAL read. This is
`ObservationAccept` with an unchanged floor. Every miss still acquires an
immediate transaction and checks again before changing the floor. A new
test holds the authentication database writer slot while reading a known
version. It timed out with the old implementation and passed after the
change. All four bounded models, 17 fault probes and both patched and
restored Rust regressions were rerun. All 27 regenerated traces matched the
replayed logs byte for byte. This change adds no new publication or retry.

### Pinned versions and pruning

In v0.2.2, `write_catalogue` and `gc_catalogues` keep versions pinned by
unfinished checkpoints, and writes trim history in batches. The pin scan only
reads: in a write it runs between `Upload` and `HeadUpload`, in GC between
`GcList` and `GcBarrier`. Neither root CAS nor its order changed, so a stale scan
still loses at the barrier when the same catalogue moved. More history stays
referenced than before, which only shrinks the set GC may delete. In `resume`,
only the handling of malformed documents changed. Which versions are pruned
stays outside the model; `blob-core --test checkpoint_pins` covers it. A
checkpoint saved in another namespace during a scan can miss its protection.

On Linux with TLC 1.7.4 and Rust 1.100.1, all four configurations matched the
counts below, all 17 model faults fired, both Rust fault patches failed their
target tests, and the 11 regenerated Local and catalogue traces replayed. The
S3 traces were not regenerated; the S3 backend did not change.

### Input limits and parallel cleanup reads

`Engine::write` now rejects an invalid content type before it reads the catalogue
or uploads anything, so a rejected call adds no step. `gc_catalogues` reads object
heads eight at a time instead of one by one. All reads still finish between
`GcList` and `GcBarrier`, and any failed read still ends the run before the
barrier. Periodic cleanup moved to its own task, so stopping the daemon can now
interrupt it between steps, as a crash already could. Every promise is checked in
each reachable state, including those where GC goes no further. In `service.rs`,
only checkpoint size and author reporting changed.

On Linux with TLC 1.7.4 and Rust 1.101.0, all four configurations matched the
counts below, all 17 model faults fired, both Rust fault patches failed their
target tests and passed after removal, and the 11 regenerated Local and catalogue
traces replayed. The S3 traces were not regenerated; the S3 backend did not change.

Saving a checkpoint also reports which pinned versions have an expiry date. It uses
the heads that the save already read and adds no storage request, so no step
changed. The Local and catalogue traces were regenerated; CI replays them against the model.

## Bounds and results

| Configuration | Bounds | States / depth |
|---|---|---:|
| `ConditionalWrite.cfg` | Legacy: 3 writers, 3 SDK attempts, 3 shared failures | 36,790 / 24 |
| `CatalogueShared.cfg` | 2 writers, same object; 2 application rounds; one GC cycle and delayed observer | 619,081 / 35 |
| `CatalogueSeparate.cfg` | Same bounds, distinct objects in one namespace | 804,085 / 35 |
| `CatalogueRetry.cfg` | 1 writer, 2 application rounds, 2 SDK attempts, 1 failure, GC and observer | 9,137 / 23 |

Two writers expose contention and preservation of an unrelated object's update;
the retry configuration adds SDK interference with GC. These are finite bounds,
not an argument for arbitrary numbers of writers or retries. All normal actions
execute across the configurations. Legacy mode disables catalogue-only steps;
shared/separate modes disable SDK failures. Separate objects cannot hit the
version-rejection branch. Retry exhaustion requires the legacy failure budget.
The dynamic `Next` coverage line counts individual GC deletions.

## Reproduce

Use one compiler job, then one JVM at a time. Set `JAVA_TOOL_OPTIONS` to a
512 MiB heap and one active processor, and `TLA_JOBS=1`. Use the **tla-check**
skill from **formal-proofs 0.5.14** for model, fault and trace command syntax.
Use its **maintain-formal-verification** `drift.sh` from the repository root.

```sh
CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked \
  --manifest-path formal/conditional-write/trace/Cargo.toml --bins
trace_dir=$(mktemp -d)
trace_target=${CARGO_TARGET_DIR:-formal/conditional-write/trace/target}
"$trace_target/debug/conditional-write-trace" "$trace_dir/local"
"$trace_target/debug/catalogue_trace" "$trace_dir/catalogue"
CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1 cargo test --locked -p blob-core -p blob-format
```

Set `CARGO_TARGET_DIR` if using another build directory. The trace crate calls the
actual workspace Engine/backend code and keeps dependency versions/checksums
aligned with the workspace. It loads no user locker or credentials. When sharing
a build directory between disposable copies, force a rebuild of changed crates
and confirm Cargo reports the intended source path before trusting the result.

For actual S3 SDK retries, use `scripts/test-s3-retries.py --provider local` with
`--server-binary` pointing to MinIO, `--binary` pointing to `s3_retry`, and
`--trace-dir "$trace_dir/s3"`. `scripts/test-s3.sh` also runs the retry harness
and CLI/MCP acceptance against RustFS or MinIO. Cloud provider claims require
rerunning the same suite with `--provider aws --profile PROFILE` or `--provider r2`
with explicitly selected credentials; those runners create and delete a fresh
bucket. For Windows use the same runner with the native server executable and add
`--rustfs` for RustFS. Add `--local-acceptance` with `BLOB_BINARY` set to also
run backend conformance and the CLI/MCP suite against the temporary bucket.
Current local checks passed on RustFS 1.0.7; earlier AWS/R2 retry results
cover the unchanged transport, not a new live catalogue deployment.

| Spec | Config / input | Expected |
|---|---|---|
| `ConditionalWrite.tla` and each catalogue wrapper | Matching config | Counts above; all listed invariants pass |
| `ConditionalWrite.tla` | Each of `skip-version`, `skip-cas`, `drop-retry-guard`; separately `ConditionalCommit` and `OneWinner` | Six detected faults |
| `CatalogueShared.tla` | `skip-version`, `skip-cas`; separately both conditional rules | Four detected faults |
| `CatalogueRetry.tla` | `drop-retry-guard`; separately both conditional rules | Two detected faults |
| `CatalogueShared.tla` | `skip-gc-barrier` / `ReferencesExist` | Detected fault |
| `CatalogueSeparate.tla` | `reuse-upload` / `ReferencesExist`; `skip-cas` / `CommittedReachable`; `lower-floor` / `AcceptedRevisionsMonotonic` | Three detected faults |
| `CatalogueSeparate.tla` | `skip-cas` / `AcknowledgedReachable` | Detected fault |
| `ConditionalWriteTrace.tla` | Local and S3 log folders | 8 distinct Local / 7 distinct S3 logs followed |
| `CatalogueTrace.tla` | Catalogue log folder | 3 distinct logs followed |
| Corresponding trace spec | Remove first Upload from Local schedule-0, first Retry from S3 lost-reply, or first HeadUpload from catalogue barrier log | Each rejected with exit 1 |

The `faults/` patches were generated from committed scratch copies with
`git diff --src-prefix=a/ --dst-prefix=b/`. Apply them only in a disposable copy;
check `git status --short` before running the named test. Each test must fail,
and must pass again after removing the patch. Recreate patches after refactors
if `git apply --check` no longer succeeds.

| Real-code patch | Failing `blob-core --test catalogues` test |
|---|---|
| `faults/skip-object-version.patch` | `concurrent_objects_and_expected_version_writers_preserve_all_commits` |
| `faults/skip-gc-barrier.patch` | `gc_barrier_prevents_a_paused_writer_publishing_deleted_uploads` |

The catalogue harness controls one writer and GC by pausing the writer after its
payload upload. Every backend call is logged; unrelated namespaces are guarded
`GcAux` steps. It verifies persisted versions and content through an independent
Engine. The schedules cover ordinary publication, an orphan deleted before an
old writer's CAS/retry, and committed data after a lost reply. The S3 harness
checks actual HTTP retries through the legacy write path, using the same backend
conditional-write implementation. Traces cover their recorded schedules only.

## Limits and upkeep

Not covered: migration, recovery-checkpoint completeness, authenticated-record
identity comparison, malformed storage, multiple GC cycles, pruning retained
history and checkpoint pins, policy changes, namespace creation, cache loss, administrative backup
acceptance, cryptographic security, or provider internals. Focused Rust and CLI
tests cover migration/recovery, index identity, policy races and delayed reads.
Explicit backup acceptance intentionally resets local floors. A lost reply can
mean a write committed; these checks promise safety, not exactly-once replies
or eventual completion.

When covered code changes, read the diff and update the model/mapping from the
code before rerunning. Include new callers of the same state in this model.
Rerun all configurations, faults and traces; replay counterexamples against real
code to distinguish implementation bugs from modeling errors. A rename needs
updated citations and checks too. Only sync covered hashes after review and
passing checks; never sync an open bug. A stale passing model does not validate
changed code. Use **maintain-formal-verification** for changes already merged.

An independent reader exercised this record in two disposable copies. It caught
a seeded version-reuse bug after aligning the model with the changed code; the
old passing model was stale. Real-code replays confirmed duplicate winners and
replacement of acknowledged data. A harmless helper rename passed all four
configurations, 17 model faults, both real-code fault/restoration checks and the
trace checks above. Neither seeded change is part of the product.

The final index-loading extraction preserves normal revision checks; explicit
backup acceptance remains outside the model and has focused regression tests.
No unresolved product bug was found in the completed bounded checks. Verification
changes are kept separate from implementation commits.

The local writer queue in `b58ae28` changes scheduling, not the publication steps
or promises. All four configurations, 17 model faults, both code-fault/restoration
checks and the trace checks above passed again. The queue regression test detects
the prior redundant retries; 32 local updates now publish without CAS conflicts.

```text
covered:
  - crates/blob-core/src/catalogue.rs 05e8bc8e9074
    > fn next_revision(
    > fn observe_revision(
    > async fn commit_catalogue(
    > async fn write_catalogue(
    > async fn gc_catalogues(
    > Ok(serde_json::json!({"tombstoned":tombstoned,"pruned":pruned}))
  - crates/blob-core/src/lib.rs e1e93008bd40
    > fn observed(&self,
    > fn namespace_writer(&self,
    > fn observation(&self,
    > async fn read_head(&self,
    > pub async fn put(
    > async fn write(
    > if options.if_version.is_some_and(|v| v != current)
    > let mode = previous.map_or(PutMode::IfAbsent,
    > pub async fn stat(&self,
  - crates/blob-backend/src/lib.rs 829d14dbaf6d
    > fn condition(mode:
    > fn page(mut entries:
  - crates/blob-backend/src/lib.rs 2697f5c900f6
    > fn persist_windows(
    > file.persist(path)
    > file = err.file;
    > impl Local {
  - crates/blob-backend/src/lib.rs b72180a4e5c6
    > fn lock(&self,
    > impl Backend for Local
    > async fn put(&self,
    > persist_windows(f, &p, std::thread::sleep)?;
    > async fn delete(&self,
  - crates/blob-fs/src/macos.rs 3debefe72267
    > fn barrier(file:
    > pub fn persist_synced(
    > fn persist_with(
    > Err(e) => Err(e),
  - crates/blob-backend/src/s3.rs 2f0aef2c444e
    > pub fn with_client(
    > fn key(&self,
  - crates/blob-backend/src/s3.rs 8f2dc2886d00
    > fn s3_error<E>(
    > impl Backend for S3
  - crates/blob-backend/src/s3.rs 37bb086d65f3
    > async fn get(&self,
    > async fn size(&self,
  - crates/blob-backend/src/s3.rs a8fa3e59d111
    > async fn put(&self,
    > async fn delete(&self,
  - crates/lockerd/src/service.rs 093f2bf6ec15
    > let if_version = p
    > async fn resume(&self,
  - Cargo.toml a2adb9d4f306
    > aws-sdk-s3 =
    > aws-config =
  - Cargo.lock b72b71f39313
    > name = "aws-config"
    > dependencies = [
  - Cargo.lock 18808a027b59
    > name = "aws-sdk-s3"
    > dependencies = [
  - Cargo.lock b66d6ef281bf
    > name = "aws-smithy-runtime"
    > dependencies = [
  - Cargo.lock 5b4187c64c68
    > name = "aws-smithy-runtime-api"
    > dependencies = [
  - Cargo.lock 2ee4c342dfda
    > name = "aws-smithy-http-client"
    > dependencies = [
  - Cargo.lock 4c5b726a6097
    > name = "aws-smithy-types"
    > dependencies = [
```
