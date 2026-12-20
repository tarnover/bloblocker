use blob_backend::{Backend, Memory, PutMode};
use blob_core::*;
use std::sync::Arc;

async fn put_with_conflict_retry(e: &Engine, ns: &str, name: &str, content: &[u8], writer: &str) {
    // Section 9.3 permits Conflict after the engine exhausts five retries.
    // The concurrency workload must retry that result, but never wait forever.
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            match e
                .put(ns, name, content, PutOptions::default(), writer)
                .await
            {
                Ok(_) => return,
                Err(error) if error.code == "conflict" => tokio::task::yield_now().await,
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .expect("concurrent write did not complete within 30 seconds");
}
#[tokio::test]
async fn ttl_append_only_and_canary() {
    let b: Arc<dyn Backend> = Arc::new(Memory::default());
    let e = Engine::init(b.clone(), &[3; 32], std::path::Path::new(":memory:"))
        .await
        .unwrap();
    let ns = "projects/canary-7f3a";
    let p = PutOptions {
        ttl: Some("2000-01-01T00:00:00Z".into()),
        tags: vec!["CANARY-7f3a".into()],
        meta: std::collections::BTreeMap::from([("secret".into(), "CANARY-7f3a".into())]),
        ..Default::default()
    };
    e.put(ns, "CANARY-7f3a", b"CANARY-7f3a", p, "agent")
        .await
        .unwrap();
    assert!(e.list(ns, false).await.unwrap().is_empty());
    e.gc().await.unwrap();
    assert!(e.list(ns, true).await.unwrap()[0].1.current.meta.deleted);
    for file in blob_backend::all(b.as_ref(), "").await.unwrap() {
        let bytes = b.get(&file.key).await.unwrap().unwrap().0;
        for needle in [b"CANARY-7f3a".as_slice(), b"canary-7f3a"] {
            assert!(!bytes.windows(needle.len()).any(|w| w == needle));
            assert!(
                !file
                    .key
                    .as_bytes()
                    .windows(needle.len())
                    .any(|w| w == needle)
            );
        }
    }
    e.configure(
        ns,
        blob_format::NamespaceConfig {
            append_only: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        e.delete(&ObjectRef::named(ns, "CANARY-7f3a"), "a")
            .await
            .err()
            .unwrap()
            .code,
        "forbidden"
    );
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_engines_200_versions() {
    let b: Arc<dyn Backend> = Arc::new(Memory::default());
    let a = Arc::new(
        Engine::init(b.clone(), &[7; 32], std::path::Path::new(":memory:"))
            .await
            .unwrap(),
    );
    a.configure(
        "projects/shared",
        blob_format::NamespaceConfig {
            max_versions: 1000,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let b = Arc::new(
        Engine::open(b, &[7; 32], std::path::Path::new(":memory:"))
            .await
            .unwrap(),
    );
    b.import_checkpoint(&a.export_checkpoint().await.unwrap())
        .await
        .unwrap();
    let mut handles = vec![];
    for (e, who) in [(a.clone(), "a"), (b, "b")] {
        handles.push(tokio::spawn(async move {
            for i in 0..100 {
                put_with_conflict_retry(
                    &e,
                    "projects/shared",
                    "counter",
                    i.to_string().as_bytes(),
                    who,
                )
                .await;
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let (_, h) = a
        .stat(&ObjectRef::named("projects/shared", "counter"), false)
        .await
        .unwrap();
    assert_eq!(h.current.version, 200);
    assert_eq!(
        h.versions.iter().map(|e| e.version).collect::<Vec<_>>(),
        (1..=200).rev().collect::<Vec<_>>()
    );
    for writer in ["a", "b"] {
        assert_eq!(
            h.versions
                .iter()
                .filter(|entry| entry.meta.written_by == writer)
                .count(),
            100
        );
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_engine_many_clients() {
    let b: Arc<dyn Backend> = Arc::new(Memory::default());
    let e = Arc::new(
        Engine::init(b, &[8; 32], std::path::Path::new(":memory:"))
            .await
            .unwrap(),
    );
    e.configure(
        "projects/busy",
        blob_format::NamespaceConfig {
            max_versions: 1000,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let e = e.clone();
        tasks.push(tokio::spawn(async move {
            for _ in 0..10 {
                put_with_conflict_retry(&e, "projects/busy", "same", b"x", "writer").await;
            }
        }));
    }
    for t in tasks {
        t.await.unwrap()
    }
    let (_, h) = e
        .stat(&ObjectRef::named("projects/busy", "same"), false)
        .await
        .unwrap();
    assert_eq!(h.current.version, 80);
}

#[tokio::test]
async fn append_only_preserves_history_at_capacity_and_through_gc() {
    let backend: Arc<dyn Backend> = Arc::new(Memory::default());
    let engine = Engine::init(backend.clone(), &[23; 32], std::path::Path::new(":memory:"))
        .await
        .unwrap();
    let ns = "projects/archive";
    engine
        .configure(
            ns,
            blob_format::NamespaceConfig {
                append_only: true,
                max_versions: 2,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    engine
        .put(ns, "note", b"original", PutOptions::default(), "writer")
        .await
        .unwrap();
    engine
        .put(ns, "note", b"second", PutOptions::default(), "writer")
        .await
        .unwrap();
    let result = engine
        .put(ns, "note", b"", PutOptions::default(), "writer")
        .await;
    assert_eq!(
        result
            .err()
            .expect("append-only history must not be truncated")
            .code,
        "retention_limit"
    );
    let mut original = ObjectRef::named(ns, "note");
    original.version = Some(1);
    engine.gc().await.unwrap();
    assert_eq!(
        engine.get(&original, false, None).await.unwrap().content,
        b"original"
    );
    assert_eq!(
        engine
            .stat(&ObjectRef::named(ns, "note"), false)
            .await
            .unwrap()
            .1
            .versions
            .len(),
        2
    );
    assert!(
        engine
            .put(
                ns,
                "expired",
                b"keep",
                PutOptions {
                    ttl: Some("2000-01-01T00:00:00Z".into()),
                    ..Default::default()
                },
                "writer"
            )
            .await
            .is_err()
    );
    assert!(
        engine
            .configure(
                ns,
                blob_format::NamespaceConfig {
                    append_only: true,
                    default_ttl: Some("1d".into()),
                    ..Default::default()
                }
            )
            .await
            .is_err()
    );
    engine
        .put(
            "projects/previous",
            "note",
            b"preserved",
            PutOptions {
                ttl: Some("2000-01-01T00:00:00Z".into()),
                ..Default::default()
            },
            "writer",
        )
        .await
        .unwrap();
    engine
        .configure(
            "projects/previous",
            blob_format::NamespaceConfig {
                append_only: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    engine.gc().await.unwrap();
    assert_eq!(
        engine
            .get(&ObjectRef::named("projects/previous", "note"), false, None)
            .await
            .unwrap()
            .content,
        b"preserved"
    );
    // Bounded retention remains available for ordinary namespaces.
    engine
        .configure(
            "projects/rolling",
            blob_format::NamespaceConfig {
                max_versions: 2,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    for data in [b"one".as_slice(), b"two", b"three"] {
        engine
            .put(
                "projects/rolling",
                "note",
                data,
                PutOptions::default(),
                "writer",
            )
            .await
            .unwrap();
    }
    assert_eq!(
        engine
            .stat(&ObjectRef::named("projects/rolling", "note"), false)
            .await
            .unwrap()
            .1
            .versions
            .len(),
        2
    );
}

#[tokio::test]
async fn append_only_gc_removes_only_abandoned_uploads() {
    let temp = tempfile::tempdir().unwrap();
    let backend = Arc::new(blob_backend::Local::new(temp.path()).unwrap());
    let engine = Engine::init(backend.clone(), &[9; 32], std::path::Path::new(":memory:"))
        .await
        .unwrap();
    let ns = "projects/retained";
    engine
        .configure(
            ns,
            blob_format::NamespaceConfig {
                append_only: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let saved = engine
        .put(ns, "note", b"keep", PutOptions::default(), "test")
        .await
        .unwrap();
    let payload = saved.entry.file;
    let (prefix, _) = payload.rsplit_once('/').unwrap();
    let abandoned = format!("{prefix}/abandoned");
    let ns_prefix = payload.split("/o/").next().unwrap();
    let first = format!("{ns_prefix}/o/aaaaaaaaaaaaaaaa/abandoned");
    for key in [&abandoned, &first] {
        backend
            .put(
                key,
                b"abandoned fixture".as_slice().into(),
                PutMode::IfAbsent,
            )
            .await
            .unwrap();
    }
    for key in [&payload, &abandoned, &first] {
        std::fs::File::options()
            .write(true)
            .open(temp.path().join(key))
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
            .unwrap();
    }
    assert_eq!(engine.gc().await.unwrap()["pruned"], 2);
    assert!(backend.get(&abandoned).await.unwrap().is_none());
    assert!(backend.get(&first).await.unwrap().is_none());
    assert_eq!(
        engine
            .get(&ObjectRef::named(ns, "note"), false, None)
            .await
            .unwrap()
            .content,
        b"keep"
    );
}

#[tokio::test]
async fn whole_backup_acceptance_reconciles_only_absent_namespace_pins() {
    for reopen in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache.db");
        let backend = Arc::new(Memory::default());
        let mut engine = Engine::init(backend.clone(), &[34; 32], &cache)
            .await
            .unwrap();
        engine
            .put(
                "projects",
                "before",
                b"retained",
                PutOptions::default(),
                "test",
            )
            .await
            .unwrap();
        // Another locker shares this device's database and must remain untouched.
        let other = Engine::init(Arc::new(Memory::default()), &[35; 32], &cache)
            .await
            .unwrap();
        other
            .put(
                "projects",
                "other",
                b"unchanged",
                PutOptions::default(),
                "test",
            )
            .await
            .unwrap();
        let pins = || {
            let db = rusqlite::Connection::open(&cache).unwrap();
            let mut query = db
                .prepare("SELECT locker,ns,mac FROM ns_pins ORDER BY locker,ns")
                .unwrap();
            query
                .query_map([], |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .unwrap()
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap()
        };
        let original_pins = pins();
        let mut backup = Vec::new();
        for file in blob_backend::all(backend.as_ref(), "").await.unwrap() {
            backup.push((
                file.key.clone(),
                backend.get(&file.key).await.unwrap().unwrap().0,
            ));
        }
        engine
            .put(
                "projects/later",
                "note",
                b"future",
                PutOptions::default(),
                "test",
            )
            .await
            .unwrap();
        assert!(pins().len() > original_pins.len());
        let current_pins = pins();
        let current_index = backend.get("index/namespaces").await.unwrap().unwrap().0;
        backend
            .put(
                "index/namespaces",
                b"invalid backup".as_slice().into(),
                PutMode::Overwrite,
            )
            .await
            .unwrap();
        assert!(engine.accept_storage_backup().await.is_err());
        assert!(engine.storage_trusted().unwrap());
        assert!(
            pins() == current_pins,
            "an invalid backup must not reset pins"
        );
        backend
            .put("index/namespaces", current_index, PutMode::Overwrite)
            .await
            .unwrap();
        for file in blob_backend::all(backend.as_ref(), "").await.unwrap() {
            backend.delete(&file.key).await.unwrap();
        }
        for (key, bytes) in backup {
            backend.put(&key, bytes, PutMode::IfAbsent).await.unwrap();
        }
        if reopen {
            engine = Engine::open(backend.clone(), &[34; 32], &cache)
                .await
                .unwrap();
        }
        assert_eq!(
            engine.namespaces().await.err().unwrap().code,
            "rollback_detected"
        );
        engine.accept_storage_backup().await.unwrap();
        assert!(
            pins() == original_pins,
            "backup acceptance must preserve only existing namespace pins"
        );
        assert!(!engine.storage_trusted().unwrap());
        assert!(other.storage_trusted().unwrap());
        engine.trust_storage().await.unwrap();
        engine
            .put(
                "projects/later",
                "note",
                b"recreated",
                PutOptions::default(),
                "test",
            )
            .await
            .unwrap();
        assert_eq!(
            engine
                .get(&ObjectRef::named("projects/later", "note"), false, None)
                .await
                .unwrap()
                .content,
            b"recreated"
        );
        assert_eq!(
            engine
                .get(&ObjectRef::named("projects", "before"), false, None)
                .await
                .unwrap()
                .content,
            b"retained"
        );
        assert_eq!(
            other
                .get(&ObjectRef::named("projects", "other"), false, None)
                .await
                .unwrap()
                .content,
            b"unchanged"
        );
    }
}
