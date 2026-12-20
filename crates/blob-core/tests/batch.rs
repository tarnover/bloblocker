use async_trait::async_trait;
use blob_backend::{Backend, BackendInfo, ETag, ListPage, Memory, PutMode};
use blob_core::{Engine, ObjectRef, PutOptions};
use bytes::Bytes;
use std::{
    ops::Range,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Semaphore;

struct Measured {
    inner: Memory,
    index_reads: AtomicUsize,
    keyring_reads: AtomicUsize,
    head_reads: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
    delay: AtomicBool,
    pause: Mutex<Option<String>>,
    entered: Semaphore,
    release: Semaphore,
}
impl Default for Measured {
    fn default() -> Self {
        Self {
            inner: Memory::default(),
            index_reads: 0.into(),
            keyring_reads: 0.into(),
            head_reads: 0.into(),
            active: 0.into(),
            peak: 0.into(),
            delay: false.into(),
            pause: Mutex::new(None),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        }
    }
}
struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
#[async_trait]
impl Backend for Measured {
    async fn get(&self, key: &str) -> blob_backend::Result<Option<(Bytes, ETag)>> {
        if key == "index/namespaces" {
            self.index_reads.fetch_add(1, Ordering::SeqCst);
        }
        if key.ends_with("/keyring") {
            self.keyring_reads.fetch_add(1, Ordering::SeqCst);
        }
        if !key.contains("/h/") {
            return self.inner.get(key).await;
        }
        self.head_reads.fetch_add(1, Ordering::SeqCst);
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        let _active = Active(&self.active);
        self.peak.fetch_max(active, Ordering::SeqCst);
        let result = self.inner.get(key).await;
        let pause = {
            let mut paused = self.pause.lock().unwrap();
            if paused.as_deref() == Some(key) {
                paused.take();
                true
            } else {
                false
            }
        };
        if pause {
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
        } else if self.delay.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        result
    }
    async fn size(&self, key: &str) -> blob_backend::Result<u64> {
        self.inner.size(key).await
    }
    async fn get_range(&self, key: &str, range: Range<u64>) -> blob_backend::Result<Bytes> {
        self.inner.get_range(key, range).await
    }
    async fn put(&self, key: &str, bytes: Bytes, mode: PutMode) -> blob_backend::Result<ETag> {
        self.inner.put(key, bytes, mode).await
    }
    async fn delete(&self, key: &str) -> blob_backend::Result<()> {
        self.inner.delete(key).await
    }
    async fn list(&self, prefix: &str, cursor: Option<String>) -> blob_backend::Result<ListPage> {
        self.inner.list(prefix, cursor).await
    }
    fn describe(&self) -> BackendInfo {
        self.inner.describe()
    }
}
impl Measured {
    fn reset(&self) {
        self.index_reads.store(0, Ordering::SeqCst);
        self.keyring_reads.store(0, Ordering::SeqCst);
        self.head_reads.store(0, Ordering::SeqCst);
        self.peak.store(0, Ordering::SeqCst);
    }
}
async fn setup() -> (Arc<Measured>, Arc<Engine>) {
    let backend = Arc::new(Measured::default());
    let engine = Arc::new(
        Engine::init_legacy(backend.clone(), &[41; 32], Path::new(":memory:"))
            .await
            .unwrap(),
    );
    (backend, engine)
}
async fn put(engine: &Engine, ns: &str, name: &str) -> ObjectRef {
    let object = engine
        .put(ns, name, b"fixture", PutOptions::default(), "writer")
        .await
        .unwrap();
    ObjectRef::uri(&object.uri).unwrap()
}
async fn head_key(backend: &Measured, r: &ObjectRef) -> String {
    let suffix = format!("/h/{}", blob_crypto::b32(&r.id.unwrap()));
    blob_backend::all(&backend.inner, "ns/")
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.key.ends_with(&suffix))
        .unwrap()
        .key
}

#[tokio::test]
async fn batch_shares_fresh_metadata_and_bounds_parallel_reads_in_input_order() {
    let (backend, engine) = setup().await;
    let mut refs = Vec::new();
    for i in 0..32 {
        refs.push(
            put(
                &engine,
                if i % 2 == 0 { "projects" } else { "artifacts" },
                &format!("file-{i}"),
            )
            .await,
        );
    }
    backend.reset();
    backend.delay.store(true, Ordering::SeqCst);
    let results = engine.stat_many(&refs, false).await.unwrap();
    for (i, result) in results.into_iter().enumerate() {
        let (uri, head) = result.unwrap();
        assert_eq!(head.current.meta.name, format!("file-{i}"));
        assert_eq!(ObjectRef::uri(&uri).unwrap().id, refs[i].id);
    }
    assert_eq!(backend.index_reads.load(Ordering::SeqCst), 1);
    assert_eq!(backend.keyring_reads.load(Ordering::SeqCst), 2);
    assert_eq!(backend.head_reads.load(Ordering::SeqCst), 32);
    assert_eq!(backend.peak.load(Ordering::SeqCst), 8);
    // A second request must fetch metadata again, even for the same references.
    engine.stat_many(&refs, false).await.unwrap();
    assert_eq!(backend.index_reads.load(Ordering::SeqCst), 2);
    assert_eq!(backend.keyring_reads.load(Ordering::SeqCst), 4);
    backend.reset();
    assert!(engine.stat_many(&[], false).await.unwrap().is_empty());
    assert_eq!(backend.index_reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn batch_preserves_duplicates_pins_missing_expiry_deletion_and_keyring_authentication() {
    let (backend, engine) = setup().await;
    let live = put(&engine, "projects", "live").await;
    let mut pinned = live.clone();
    pinned.version = Some(1);
    put(&engine, "projects", "live").await;
    let expired = engine
        .put(
            "projects",
            "expired",
            b"x",
            PutOptions {
                ttl: Some("2000-01-01T00:00:00Z".into()),
                ..Default::default()
            },
            "writer",
        )
        .await
        .unwrap();
    let expired = ObjectRef::uri(&expired.uri).unwrap();
    let deleted = put(&engine, "projects", "deleted").await;
    engine.delete(&deleted, "writer").await.unwrap();
    let refs = vec![
        live.clone(),
        pinned.clone(),
        live.clone(),
        expired.clone(),
        deleted.clone(),
        ObjectRef::named("projects", "absent"),
        ObjectRef::named("absent", "file"),
    ];
    let results = engine.stat_many(&refs, false).await.unwrap();
    assert_eq!(results.len(), refs.len());
    for r in &results[..3] {
        assert_eq!(r.as_ref().unwrap().1.current.version, 2);
    }
    assert_eq!(results[1].as_ref().unwrap().1.versions[1].version, 1);
    for result in &results[3..] {
        assert_eq!(result.as_ref().err().unwrap().code, "not_found");
    }
    assert!(
        engine
            .stat_many(&[expired, deleted], true)
            .await
            .unwrap()
            .iter()
            .all(Result::is_ok)
    );
    engine
        .configure(
            "projects",
            blob_format::NamespaceConfig {
                max_versions: 1,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    put(&engine, "projects", "live").await;
    assert_eq!(
        engine.stat_many(&[pinned], false).await.unwrap()[0]
            .as_ref()
            .err()
            .unwrap()
            .code,
        "not_found"
    );
    let keyring = blob_backend::all(&backend.inner, "ns/")
        .await
        .unwrap()
        .into_iter()
        .find(|e| {
            e.key
                == format!(
                    "ns/{}/keyring",
                    blob_crypto::b32(&blob_crypto::Account::new(&[41; 32]).ns_id("projects"))
                )
        })
        .unwrap()
        .key;
    let mut bytes = backend
        .inner
        .get(&keyring)
        .await
        .unwrap()
        .unwrap()
        .0
        .to_vec();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    backend
        .inner
        .put(&keyring, bytes.into(), PutMode::Overwrite)
        .await
        .unwrap();
    assert_eq!(
        engine
            .stat_many(&[live, ObjectRef::named("artifacts", "missing")], false)
            .await
            .unwrap()[0]
            .as_ref()
            .err()
            .unwrap()
            .code,
        "integrity_error"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delayed_reads_serialize_per_object_survive_lock_reclamation_and_detect_real_rollback() {
    let (backend, engine) = setup().await;
    let tracked = put(&engine, "projects", "tracked").await;
    let mut unrelated = Vec::new();
    for i in 0..280 {
        unrelated.push(put(&engine, "artifacts", &format!("other-{i}")).await);
    }
    let key = head_key(&backend, &tracked).await;
    let old = backend.inner.get(&key).await.unwrap().unwrap().0;
    *backend.pause.lock().unwrap() = Some(key.clone());
    let first = tokio::spawn({
        let engine = engine.clone();
        let r = tracked.clone();
        async move { engine.stat(&r, false).await }
    });
    tokio::time::timeout(Duration::from_secs(5), backend.entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    // More than 256 unrelated observations force lock-registry reclamation.
    let others = tokio::time::timeout(Duration::from_secs(5), engine.stat_many(&unrelated, false))
        .await
        .expect("an unrelated object waited on the paused head")
        .unwrap();
    assert!(others.iter().all(Result::is_ok));
    let remote = Engine::open(backend.clone(), &[41; 32], Path::new(":memory:"))
        .await
        .unwrap();
    put(&remote, "projects", "tracked").await;
    let second = engine.stat(&tracked, false);
    tokio::pin!(second);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut second)
            .await
            .is_err(),
        "same-object read overtook a captured old response"
    );
    backend.release.add_permits(1);
    assert_eq!(first.await.unwrap().unwrap().1.current.version, 1);
    assert_eq!(second.await.unwrap().1.current.version, 2);
    backend
        .inner
        .put(&key, old, PutMode::Overwrite)
        .await
        .unwrap();
    assert_eq!(
        engine
            .stat_many(std::slice::from_ref(&tracked), false)
            .await
            .unwrap()[0]
            .as_ref()
            .err()
            .unwrap()
            .code,
        "rollback_detected"
    );
    engine.accept_rollback(&tracked).await.unwrap();
    assert_eq!(
        engine
            .stat(&tracked, false)
            .await
            .unwrap()
            .1
            .current
            .version,
        1
    );
}

#[tokio::test]
async fn uncached_listing_is_bounded_and_cached_listing_still_detects_rollback() {
    let (backend, engine) = setup().await;
    let mut refs = Vec::new();
    for i in 0..20 {
        refs.push(put(&engine, "projects", &format!("file-{i}")).await);
    }
    backend.reset();
    backend.delay.store(true, Ordering::SeqCst);
    assert_eq!(engine.list("projects", false).await.unwrap().len(), 20);
    assert_eq!(backend.peak.load(Ordering::SeqCst), 8);
    let key = head_key(&backend, &refs[0]).await;
    let old = backend.inner.get(&key).await.unwrap().unwrap().0;
    put(&engine, "projects", "file-0").await;
    assert_eq!(
        engine
            .stat(&refs[0], false)
            .await
            .unwrap()
            .1
            .current
            .version,
        2
    );
    backend
        .inner
        .put(&key, old, PutMode::Overwrite)
        .await
        .unwrap();
    assert_eq!(
        engine.list("projects", false).await.err().unwrap().code,
        "rollback_detected"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observations_tolerate_other_writers_to_the_shared_sqlite_database() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("cache.sqlite");
    let backend = Arc::new(Memory::default());
    let engine = Engine::init_legacy(backend, &[42; 32], &path)
        .await
        .unwrap();
    let reference = put(&engine, "projects", "fixture").await;
    let external = rusqlite::Connection::open(&path).unwrap();
    external.busy_timeout(Duration::from_secs(5)).unwrap();
    external
        .execute_batch("CREATE TABLE unrelated (value INTEGER); INSERT INTO unrelated VALUES (0);")
        .unwrap();
    // A matching floor must remain readable while another connection
    // reserves the WAL writer slot. An unnecessary BEGIN IMMEDIATE times out.
    engine.stat(&reference, false).await.unwrap();
    external
        .execute_batch("BEGIN IMMEDIATE; UPDATE unrelated SET value = value + 1;")
        .unwrap();
    assert_eq!(
        engine
            .stat(&reference, false)
            .await
            .unwrap()
            .1
            .current
            .version,
        1
    );
    external.execute_batch("COMMIT").unwrap();
    let running = Arc::new(AtomicBool::new(true));
    let writing = running.clone();
    let writer = std::thread::spawn(move || {
        let mut writes = 0;
        while writing.load(Ordering::SeqCst) {
            external
                .execute("UPDATE unrelated SET value = value + 1", [])
                .unwrap();
            writes += 1;
            std::thread::sleep(Duration::from_micros(100));
        }
        writes
    });
    let result: blob_ipc::Result<()> = async {
        for _ in 0..500 {
            assert_eq!(engine.stat(&reference, false).await?.1.current.version, 1);
        }
        Ok(())
    }
    .await;
    running.store(false, Ordering::SeqCst);
    assert!(writer.join().unwrap() > 0);
    assert!(
        result.is_ok(),
        "concurrent cache writer broke observation: {result:?}"
    );
}
