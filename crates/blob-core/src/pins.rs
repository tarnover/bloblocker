//! Versions named by unfinished checkpoints, which history pruning must keep.
use super::*;

/// Content type of objects written by `blob_checkpoint`.
pub const CHECKPOINT_TYPE: &str = "application/vnd.blob.checkpoint+json";

struct Pin {
    ns: String,
    obj: [u8; 10],
    version: u64,
}
/// Parsed pins by immutable head file. Only changed heads are read again.
#[derive(Default)]
pub(super) struct Pins(HashMap<String, Arc<[Pin]>>);
impl Pins {
    pub(super) fn versions(&self, ns: &str, obj: &[u8; 10]) -> BTreeSet<u64> {
        self.0
            .values()
            .flat_map(|pins| pins.iter())
            .filter(|p| p.ns == ns && p.obj == *obj)
            .map(|p| p.version)
            .collect()
    }
}

/// Pinned references of one checkpoint document. Finished checkpoints and
/// documents that are not valid checkpoints pin nothing.
fn parse(content: &[u8]) -> Vec<Pin> {
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(content) else {
        return Vec::new();
    };
    if matches!(doc["status"].as_str(), None | Some("done" | "abandoned")) {
        return Vec::new();
    }
    doc["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| ObjectRef::uri(a["uri"].as_str()?).ok())
        .filter_map(|r| {
            Some(Pin {
                ns: r.namespace,
                obj: r.id?,
                version: r.version?,
            })
        })
        .collect()
}
/// Keep the newest `keep` versions and every pinned one. Reports whether any
/// version was dropped.
pub(super) fn prune(versions: &mut Vec<Entry>, keep: usize, pinned: &BTreeSet<u64>) -> bool {
    let before = versions.len();
    let mut position = 0;
    versions.retain(|e| {
        position += 1;
        position <= keep || pinned.contains(&e.version)
    });
    versions.len() != before
}
/// Whether this write should prune. Pruning reads every namespace, so a long
/// history is trimmed at every tenth of its limit instead of on each write.
pub(super) fn prune_due(len: usize, max: usize, version: u64) -> bool {
    len > max && version.is_multiple_of((max as u64 / 10).max(1))
}
impl Engine {
    /// Versions pinned by the current version of every unfinished checkpoint.
    /// An error means the pins are unknown: callers must not prune.
    pub(super) async fn checkpoint_pins(&self) -> Result<Arc<Pins>> {
        let known = self.pins.lock().map_err(|_| Error::internal())?.clone();
        let known = &known;
        let scans = stream::iter(self.namespace_names().await?)
            .map(|path| async move { self.namespace_pins(&path, known).await })
            .buffered(8)
            .try_collect::<Vec<_>>()
            .await?;
        // Replacing the whole cache also drops superseded heads.
        let fresh = Arc::new(Pins(scans.into_iter().flatten().collect()));
        *self.pins.lock().map_err(|_| Error::internal())? = fresh.clone();
        Ok(fresh)
    }
    async fn namespace_pins(&self, path: &str, known: &Pins) -> Result<Vec<(String, Arc<[Pin]>)>> {
        let keys = self.namespace(path, false).await?;
        let keys = &keys;
        stream::iter(keys.catalogue_entries()?)
            .map(|(obj, reference)| async move {
                if let Some(pins) = known.0.get(reference.file()) {
                    return Ok((reference.file().to_owned(), pins.clone()));
                }
                let head = self.immutable_head(keys, &obj, &reference).await?;
                let meta = &head.current.meta;
                let pins = if meta.deleted || meta.content_type != CHECKPOINT_TYPE {
                    Vec::new()
                } else {
                    let r = ObjectRef {
                        namespace: path.into(),
                        name: None,
                        id: Some(obj),
                        version: Some(head.current.version),
                    };
                    parse(&self.get(&r, true, None).await?.content)
                };
                Ok((reference.file().to_owned(), pins.into()))
            })
            .buffered(8)
            .try_collect()
            .await
    }
}
