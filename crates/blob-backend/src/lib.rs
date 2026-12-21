//! Dumb byte storage with compare-and-swap. Backend keys never contain plaintext names.
use async_trait::async_trait;
use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::RwLock;
pub type ETag = String;
#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    #[error("precondition failed")]
    PreconditionFailed,
    #[error("backend unavailable")]
    Unavailable,
    #[error("permission denied")]
    Permission,
    #[error("invalid backend operation")]
    Other,
}
pub type Result<T> = std::result::Result<T, Error>;
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound,
            std::io::ErrorKind::PermissionDenied => Self::Permission,
            _ => Self::Unavailable,
        }
    }
}
#[derive(Clone)]
pub enum PutMode {
    Overwrite,
    IfAbsent,
    IfMatch(ETag),
}
#[derive(Clone, Debug)]
pub struct ListEntry {
    pub key: String,
    pub size: u64,
    /// Opaque validator when supplied; immutable payload listings may omit it.
    pub etag: ETag,
    pub modified: u64,
}
pub struct ListPage {
    pub entries: Vec<ListEntry>,
    pub next: Option<String>,
}
pub struct BackendInfo {
    pub kind: String,
    pub root: String,
    pub supports_cas: bool,
}
#[async_trait]
pub trait Backend: Send + Sync + 'static {
    async fn get(&self, key: &str) -> Result<Option<(Bytes, ETag)>>;
    async fn get_range(&self, key: &str, range: Range<u64>) -> Result<Bytes>;
    async fn size(&self, key: &str) -> Result<u64>;
    async fn put(&self, key: &str, data: Bytes, mode: PutMode) -> Result<ETag>;
    async fn delete(&self, key: &str) -> Result<()>;
    async fn list(&self, prefix: &str, cursor: Option<String>) -> Result<ListPage>;
    fn describe(&self) -> BackendInfo;
}
fn etag(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn validate(key: &str) -> Result<()> {
    if key.is_empty()
        || key.starts_with('/')
        || key
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.'))
        || key.contains('\\')
        || key.chars().any(char::is_control)
    {
        Err(Error::Permission)
    } else {
        Ok(())
    }
}
fn condition(mode: &PutMode, current: Option<&str>) -> Result<()> {
    match mode {
        PutMode::IfAbsent if current.is_some() => Err(Error::PreconditionFailed),
        PutMode::IfMatch(tag) if current != Some(tag.as_str()) => Err(Error::PreconditionFailed),
        _ => Ok(()),
    }
}
fn page(mut entries: Vec<ListEntry>, prefix: &str, cursor: Option<String>) -> ListPage {
    entries.retain(|e| e.key.starts_with(prefix) && cursor.as_ref().is_none_or(|c| e.key > *c));
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    let more = entries.len() > 200;
    entries.truncate(200);
    let next = if more {
        entries.last().map(|e| e.key.clone())
    } else {
        None
    };
    ListPage { entries, next }
}
type MemoryMap = BTreeMap<String, (Bytes, ETag, u64)>;
#[derive(Default)]
pub struct Memory {
    objects: RwLock<MemoryMap>,
}
#[async_trait]
impl Backend for Memory {
    async fn get(&self, key: &str) -> Result<Option<(Bytes, ETag)>> {
        Ok(self
            .objects
            .read()
            .await
            .get(key)
            .map(|(b, t, _)| (b.clone(), t.clone())))
    }
    async fn size(&self, key: &str) -> Result<u64> {
        Ok(self.get(key).await?.ok_or(Error::NotFound)?.0.len() as u64)
    }
    async fn get_range(&self, key: &str, r: Range<u64>) -> Result<Bytes> {
        let (b, _) = self.get(key).await?.ok_or(Error::NotFound)?;
        if r.start > r.end || r.end > b.len() as u64 {
            return Err(Error::Other);
        }
        Ok(b.slice(r.start as usize..r.end as usize))
    }
    async fn put(&self, key: &str, data: Bytes, mode: PutMode) -> Result<ETag> {
        validate(key)?;
        let mut map = self.objects.write().await;
        condition(&mode, map.get(key).map(|(_, t, _)| t.as_str()))?;
        let t = etag(&data);
        map.insert(key.into(), (data, t.clone(), now()));
        Ok(t)
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.objects.write().await.remove(key);
        Ok(())
    }
    async fn list(&self, p: &str, c: Option<String>) -> Result<ListPage> {
        Ok(page(
            self.objects
                .read()
                .await
                .iter()
                .map(|(key, (b, t, m))| ListEntry {
                    key: key.clone(),
                    size: b.len() as u64,
                    etag: t.clone(),
                    modified: *m,
                })
                .collect(),
            p,
            c,
        ))
    }
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            kind: "memory".into(),
            root: String::new(),
            supports_cas: true,
        }
    }
}
#[derive(Clone)]
pub struct Local {
    root: PathBuf,
}
pub use blob_fs::{private_dir, private_file};

#[cfg(windows)]
fn persist_windows(
    mut file: tempfile::NamedTempFile,
    path: &Path,
    mut wait: impl FnMut(std::time::Duration),
) -> std::io::Result<()> {
    // A concurrent reader can briefly prevent Windows from replacing the target.
    // Keep the writer lock and the same synced file for every attempt.
    let mut delays = [1, 2, 4, 8, 16].into_iter();
    loop {
        let Err(err) = file.persist(path) else {
            return Ok(());
        };
        // ERROR_ACCESS_DENIED or ERROR_SHARING_VIOLATION.
        if !matches!(err.error.raw_os_error(), Some(5 | 32)) {
            return Err(err.error);
        }
        let Some(ms) = delays.next() else {
            return Err(err.error);
        };
        file = err.file;
        wait(std::time::Duration::from_millis(ms));
    }
}

impl Local {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        private_dir(root.as_ref())?;
        let root = std::fs::canonicalize(root)?;
        private_dir(&root.join(".locks"))?;
        Ok(Self { root })
    }
    fn path(&self, key: &str) -> Result<PathBuf> {
        validate(key)?;
        let mut p = self.root.clone();
        for segment in key.split('/') {
            #[cfg(windows)]
            blob_fs::windows::component(segment.as_ref())?;
            p.push(segment);
            match std::fs::symlink_metadata(&p) {
                Ok(m) => {
                    if blob_fs::is_link(&m) {
                        return Err(Error::Permission);
                    }
                    #[cfg(windows)]
                    if std::fs::canonicalize(&p)?.file_name() != p.file_name() {
                        return Err(Error::Permission);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(p)
    }
    fn lock(&self, key: &str) -> Result<std::fs::File> {
        #[cfg(windows)]
        let key = key.to_uppercase();
        let p = self.root.join(".locks").join(etag(key.as_bytes()));
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let f = opts.open(p)?;
        #[cfg(windows)]
        if blob_fs::is_link(&f.metadata()?) {
            return Err(Error::Permission);
        }
        f.lock()?;
        Ok(f)
    }
    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(Local) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || f(me))
            .await
            .map_err(|_| Error::Other)?
    }
}
#[async_trait]
impl Backend for Local {
    async fn get(&self, key: &str) -> Result<Option<(Bytes, ETag)>> {
        let key = key.to_owned();
        self.blocking(move |s| match std::fs::read(s.path(&key)?) {
            Ok(b) => {
                let t = etag(&b);
                Ok(Some((b.into(), t)))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        })
        .await
    }
    async fn size(&self, key: &str) -> Result<u64> {
        let key = key.to_owned();
        self.blocking(move |s| Ok(std::fs::metadata(s.path(&key)?)?.len()))
            .await
    }
    async fn get_range(&self, key: &str, r: Range<u64>) -> Result<Bytes> {
        let key = key.to_owned();
        self.blocking(move |s| {
            let mut f = std::fs::File::open(s.path(&key)?)?;
            if r.start > r.end || r.end > f.metadata()?.len() {
                return Err(Error::Other);
            }
            f.seek(SeekFrom::Start(r.start))?;
            let mut b = vec![0; (r.end - r.start) as usize];
            f.read_exact(&mut b)?;
            Ok(b.into())
        })
        .await
    }
    async fn put(&self, key: &str, data: Bytes, mode: PutMode) -> Result<ETag> {
        let key = key.to_owned();
        self.blocking(move |s| {
            validate(&key)?;
            let _lock = s.lock(&key)?;
            let p = s.path(&key)?;
            let old = match std::fs::read(&p) {
                Ok(b) => Some(etag(&b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            condition(&mode, old.as_deref())?;
            let parent = p.parent().ok_or(Error::Other)?;
            private_dir(parent)?;
            let mut f = tempfile::NamedTempFile::new_in(parent)?;
            private_file(f.path())?;
            f.write_all(&data)?;
            #[cfg(target_os = "macos")]
            blob_fs::macos::persist_synced(f, &p)?;
            #[cfg(not(target_os = "macos"))]
            {
                f.as_file().sync_all()?;
                #[cfg(windows)]
                persist_windows(f, &p, std::thread::sleep)?;
                #[cfg(not(windows))]
                f.persist(&p).map_err(|e| Error::from(e.error))?;
                blob_fs::sync_directory(parent)?;
            }
            Ok(etag(&data))
        })
        .await
    }
    async fn delete(&self, key: &str) -> Result<()> {
        let key = key.to_owned();
        self.blocking(move |s| {
            validate(&key)?;
            let _lock = s.lock(&key)?;
            let p = s.path(&key)?;
            match std::fs::remove_file(&p) {
                Ok(()) => {
                    blob_fs::sync_directory(p.parent().ok_or(Error::Other)?)?;
                    Ok(())
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.into()),
            }
        })
        .await
    }
    async fn list(&self, p: &str, c: Option<String>) -> Result<ListPage> {
        let p = p.to_owned();
        self.blocking(move |s| {
            fn walk(root: &Path, p: &Path, prefix: &str, out: &mut Vec<ListEntry>) -> Result<()> {
                for e in std::fs::read_dir(p)? {
                    let e = e?;
                    if e.file_name().to_string_lossy().starts_with('.') {
                        continue;
                    }
                    let m = e.file_type()?;
                    if blob_fs::is_link(&e.path().symlink_metadata()?) {
                        return Err(Error::Permission);
                    }
                    if m.is_dir() {
                        {
                            let rel = e
                                .path()
                                .strip_prefix(root)
                                .map_err(|_| Error::Other)?
                                .to_string_lossy()
                                .replace('\\', "/");
                            if prefix.starts_with(&format!("{rel}/")) || rel.starts_with(prefix) {
                                walk(root, &e.path(), prefix, out)?
                            }
                        }
                    } else if m.is_file() {
                        let path = e.path();
                        let rel = path
                            .strip_prefix(root)
                            .map_err(|_| Error::Other)?
                            .to_string_lossy()
                            .replace('\\', "/");
                        if !rel.starts_with(prefix) {
                            continue;
                        }
                        let metadata = e.metadata()?;
                        // Immutable payloads are enumerated for GC; no caller uses their ETags.
                        let tag = if rel.split('/').nth(2) == Some("o") {
                            String::new()
                        } else {
                            etag(&std::fs::read(&path)?)
                        };
                        out.push(ListEntry {
                            key: path
                                .strip_prefix(root)
                                .map_err(|_| Error::Other)?
                                .to_string_lossy()
                                .replace('\\', "/"),
                            size: metadata.len(),
                            etag: tag,
                            modified: e
                                .metadata()?
                                .modified()?
                                .duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs(),
                        });
                    }
                }
                Ok(())
            }
            let mut out = Vec::new();
            walk(&s.root, &s.root, &p, &mut out)?;
            Ok(page(out, &p, c))
        })
        .await
    }
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            kind: "local".into(),
            root: self.root.display().to_string(),
            supports_cas: true,
        }
    }
}
mod s3;
pub use s3::S3;
pub async fn all(backend: &dyn Backend, prefix: &str) -> Result<Vec<ListEntry>> {
    let mut cursor = None;
    let mut out = vec![];
    loop {
        let p = backend.list(prefix, cursor).await?;
        out.extend(p.entries);
        cursor = p.next;
        if cursor.is_none() {
            return Ok(out);
        }
    }
}
/// Non-destructive probe under a unique caller-supplied random key.
pub async fn probe(b: &dyn Backend, key: &str) -> Result<()> {
    b.put(key, Bytes::from_static(b"a"), PutMode::IfAbsent)
        .await?;
    let result = async {
        if !matches!(
            b.put(key, Bytes::from_static(b"b"), PutMode::IfAbsent)
                .await,
            Err(Error::PreconditionFailed)
        ) {
            return Err(Error::Other);
        }
        if !matches!(
            b.put(
                key,
                Bytes::from_static(b"c"),
                PutMode::IfMatch("stale".into())
            )
            .await,
            Err(Error::PreconditionFailed)
        ) {
            return Err(Error::Other);
        }
        let (_, t) = b.get(key).await?.ok_or(Error::NotFound)?;
        b.put(key, Bytes::from_static(b"d"), PutMode::IfMatch(t))
            .await?;
        if b.get(key).await?.ok_or(Error::NotFound)?.0.as_ref() != b"d" {
            return Err(Error::Other);
        }
        Ok(())
    }
    .await;
    let cleanup = b.delete(key).await;
    result.and(cleanup)
}
pub async fn conformance(b: Arc<dyn Backend>) {
    let tag = b
        .put("test/a", Bytes::from_static(b"hello"), PutMode::IfAbsent)
        .await
        .unwrap();
    assert!(matches!(
        b.put("test/a", Bytes::new(), PutMode::IfAbsent).await,
        Err(Error::PreconditionFailed)
    ));
    assert!(matches!(
        b.put("test/a", Bytes::new(), PutMode::IfMatch("stale".into()))
            .await,
        Err(Error::PreconditionFailed)
    ));
    assert_eq!(b.get_range("test/a", 1..4).await.unwrap().as_ref(), b"ell");
    b.put("test/a", Bytes::from_static(b"new"), PutMode::IfMatch(tag))
        .await
        .unwrap();
    b.delete("test/a").await.unwrap();
    assert!(b.get("test/a").await.unwrap().is_none());
    for i in 0..1001 {
        b.put(&format!("pages/{i:04}"), Bytes::new(), PutMode::IfAbsent)
            .await
            .unwrap();
    }
    assert_eq!(all(b.as_ref(), "pages/").await.unwrap().len(), 1001);
    probe(b.as_ref(), "probe/key").await.unwrap();
    b.put("counter", Bytes::from_static(b"0"), PutMode::IfAbsent)
        .await
        .unwrap();
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let b = b.clone();
        tasks.push(tokio::spawn(async move {
            for _ in 0..50 {
                loop {
                    let (v, t) = b.get("counter").await.unwrap().unwrap();
                    let n = std::str::from_utf8(&v).unwrap().parse::<u64>().unwrap() + 1;
                    match b
                        .put("counter", n.to_string().into(), PutMode::IfMatch(t))
                        .await
                    {
                        Ok(_) => break,
                        Err(Error::PreconditionFailed) => {}
                        Err(e) => panic!("{e}"),
                    }
                }
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(b.get("counter").await.unwrap().unwrap().0.as_ref(), b"800");
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn replacement_retries_until_reader_releases_target() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("head");
        std::fs::write(&path, b"old").unwrap();
        let mut reader = Some(
            std::fs::File::options()
                .read(true)
                .share_mode(1)
                .open(&path)
                .unwrap(),
        );
        let mut file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        file.write_all(b"new").unwrap();
        file.as_file().sync_all().unwrap();

        // Release the reader at the first retry instead of racing a timer.
        persist_windows(file, &path, |_| {
            assert_eq!(std::fs::read(&path).unwrap(), b"old");
            drop(reader.take());
        })
        .unwrap();
        assert!(reader.is_none());
        assert_eq!(std::fs::read(path).unwrap(), b"new");
    }

    #[tokio::test]
    async fn memory() {
        conformance(Arc::new(Memory::default())).await;
    }
    #[tokio::test]
    async fn local() {
        let d = tempfile::tempdir().unwrap();
        conformance(Arc::new(Local::new(d.path()).unwrap())).await;
    }
    #[tokio::test]
    async fn local_payload_listing_uses_metadata_but_heads_keep_etags() {
        let temp = tempfile::tempdir().unwrap();
        let backend = Local::new(temp.path()).unwrap();
        let payload = "ns/example/o/object/version";
        let head = "ns/example/h/object";
        backend
            .put(payload, Bytes::from_static(b"payload"), PutMode::IfAbsent)
            .await
            .unwrap();
        let tag = backend
            .put(head, Bytes::from_static(b"head"), PutMode::IfAbsent)
            .await
            .unwrap();
        let entries = all(&backend, "ns/").await.unwrap();
        let item = entries.iter().find(|entry| entry.key == payload).unwrap();
        assert_eq!(item.size, 7);
        assert!(item.etag.is_empty());
        assert_eq!(
            entries.iter().find(|entry| entry.key == head).unwrap().etag,
            tag
        );
    }
    #[tokio::test]
    #[ignore = "requires BLOB_TEST_S3_BUCKET and AWS credentials"]
    async fn s3() {
        let bucket = std::env::var("BLOB_TEST_S3_BUCKET").unwrap();
        let prefix = std::env::var("BLOB_TEST_S3_PREFIX").unwrap_or("conformance".into());
        conformance(Arc::new(
            S3::new(
                &bucket,
                &prefix,
                std::env::var("AWS_ENDPOINT_URL").ok().as_deref(),
                None,
            )
            .unwrap(),
        ))
        .await;
    }
}
