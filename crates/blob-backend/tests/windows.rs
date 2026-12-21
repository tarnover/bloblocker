#![cfg(windows)]
use blob_backend::{Backend, Local, PutMode};
use std::{fs::File, os::windows::fs::OpenOptionsExt};

#[tokio::test]
async fn replacement_failure_leaves_previous_version_and_guard_intact() {
    let temp = tempfile::tempdir().unwrap();
    let b = Local::new(temp.path()).unwrap();
    let tag = b
        .put("head", "original".into(), PutMode::IfAbsent)
        .await
        .unwrap();
    let reader = File::options()
        .read(true)
        .share_mode(1)
        .open(temp.path().join("head"))
        .unwrap();
    assert!(
        b.put("head", "next".into(), PutMode::IfMatch(tag.clone()))
            .await
            .is_err()
    );
    assert!(b.delete("head").await.is_err());
    drop(reader);
    let reopened = Local::new(temp.path()).unwrap();
    let (bytes, old) = reopened.get("head").await.unwrap().unwrap();
    assert_eq!(old, tag);
    assert_eq!(bytes.as_ref(), b"original");
    reopened
        .put("head", "next".into(), PutMode::IfMatch(tag.clone()))
        .await
        .unwrap();
    assert!(matches!(
        b.put("head", "stale".into(), PutMode::IfMatch(tag)).await,
        Err(blob_backend::Error::PreconditionFailed)
    ));
    assert_eq!(b.get("head").await.unwrap().unwrap().0.as_ref(), b"next");
}

#[tokio::test]
async fn reject_windows_aliases_and_keep_long_paths() {
    let temp = tempfile::tempdir().unwrap();
    let b = Local::new(temp.path()).unwrap();
    b.put("case/head", "value".into(), PutMode::IfAbsent)
        .await
        .unwrap();
    for name in [
        "CASE/head",
        "case/Head",
        "case/head.",
        "head:stream",
        "NUL.txt",
        "aux",
        "COM1",
        "LPT2.log",
        "C:/escape",
        r"\\host\share",
    ] {
        assert!(
            b.put(name, "bad".into(), PutMode::IfAbsent).await.is_err(),
            "{name}"
        );
        assert!(b.get(name).await.is_err(), "{name}");
    }
    let key = format!("{}head", "directory/".repeat(32));
    b.put(&key, "long".into(), PutMode::IfAbsent).await.unwrap();
    assert_eq!(b.get(&key).await.unwrap().unwrap().0.as_ref(), b"long");
}
