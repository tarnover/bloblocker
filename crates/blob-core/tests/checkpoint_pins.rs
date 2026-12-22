//! Unfinished checkpoints keep the versions they pin.
use blob_backend::{Backend, Memory};
use blob_core::*;
use blob_format::NamespaceConfig;
use std::sync::Arc;

const REPORTS: &str = "projects/review";

async fn engine(max_versions: usize) -> (Arc<dyn Backend>, Engine) {
    let backend: Arc<dyn Backend> = Arc::new(Memory::default());
    let e = Engine::init(backend.clone(), &[5; 32], std::path::Path::new(":memory:"))
        .await
        .unwrap();
    let config = NamespaceConfig {
        max_versions,
        ..Default::default()
    };
    e.configure(REPORTS, config).await.unwrap();
    (backend, e)
}
async fn report(e: &Engine, content: &str) -> Object {
    e.put(
        REPORTS,
        "output.txt",
        content.as_bytes(),
        Default::default(),
        "a",
    )
    .await
    .unwrap()
}
async fn save(e: &Engine, ns: &str, task: &str, content: impl AsRef<[u8]>) -> Object {
    let options = PutOptions {
        content_type: Some(CHECKPOINT_TYPE.into()),
        ..Default::default()
    };
    e.put(ns, task, content.as_ref(), options, "a")
        .await
        .unwrap()
}
fn checkpoint(status: &str, uri: &str) -> String {
    format!(r#"{{"task":"t","status":"{status}","artifacts":[{{"uri":"{uri}"}}]}}"#)
}
async fn versions(e: &Engine) -> Vec<u64> {
    let r = ObjectRef::named(REPORTS, "output.txt");
    let (_, head) = e.stat(&r, true).await.unwrap();
    head.versions.iter().map(|v| v.version).collect()
}

#[tokio::test]
async fn pinned_evidence_survives_the_history_limit_until_the_task_finishes() {
    let (_, e) = engine(2).await;
    let uri = report(&e, "evidence").await.uri;
    let pinned = format!("{uri}@1");
    save(&e, "checkpoints", "t", checkpoint("in_progress", &pinned)).await;
    for i in 2..=6 {
        report(&e, &format!("run {i}")).await;
    }
    assert_eq!(versions(&e).await, [6, 5, 1]);
    e.gc().await.unwrap();
    assert_eq!(versions(&e).await, [6, 5, 1]);
    let kept = e
        .get(&ObjectRef::uri(&pinned).unwrap(), false, None)
        .await
        .unwrap();
    assert_eq!(kept.content, b"evidence");
    // Only the current checkpoint version counts, and finished work releases it.
    save(&e, "checkpoints", "t", checkpoint("done", &pinned)).await;
    e.gc().await.unwrap();
    assert_eq!(versions(&e).await, [6, 5]);
}

#[tokio::test]
async fn other_checkpoint_documents_do_not_hold_history() {
    let (_, e) = engine(1).await;
    let uri = report(&e, "one").await.uri;
    let pinned = format!("{uri}@1");
    save(&e, "checkpoints", "malformed", "not json").await;
    save(
        &e,
        "checkpoints",
        "odd",
        r#"{"status":"blocked","artifacts":[7,{"uri":"x"}]}"#,
    )
    .await;
    save(&e, "checkpoints", "floating", checkpoint("blocked", &uri)).await;
    save(&e, "checkpoints", "left", checkpoint("abandoned", &pinned)).await;
    save(&e, "checkpoints", "gone", checkpoint("blocked", &pinned)).await;
    e.delete(&ObjectRef::named("checkpoints", "gone"), "a")
        .await
        .unwrap();
    report(&e, "two").await;
    assert_eq!(versions(&e).await, [2]);
}

#[tokio::test]
async fn unreadable_pins_postpone_pruning_without_blocking_writes() {
    let (backend, e) = engine(1).await;
    let uri = report(&e, "one").await.uri;
    let saved = save(
        &e,
        "checkpoints",
        "t",
        checkpoint("blocked", &format!("{uri}@1")),
    )
    .await;
    let file = saved.entry.file;
    let bytes = backend.get(&file).await.unwrap().unwrap().0;
    backend.delete(&file).await.unwrap();
    report(&e, "two").await;
    report(&e, "three").await;
    e.gc().await.unwrap();
    assert_eq!(versions(&e).await, [3, 2, 1]);
    backend
        .put(&file, bytes, blob_backend::PutMode::IfAbsent)
        .await
        .unwrap();
    e.gc().await.unwrap();
    assert_eq!(versions(&e).await, [3, 1]);
}

#[tokio::test]
async fn long_histories_are_trimmed_in_batches_and_by_gc() {
    let (_, e) = engine(20).await;
    for i in 0..23 {
        report(&e, &i.to_string()).await;
    }
    // Writes trim at every tenth of the limit; version 22 was the last to do so.
    assert_eq!(versions(&e).await.len(), 21);
    e.gc().await.unwrap();
    assert_eq!(versions(&e).await, (4..=23).rev().collect::<Vec<_>>());
}
