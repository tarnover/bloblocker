//! Catalogue commit protocol. Only a successful root CAS publishes immutable data.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct HeadRef {
    file: String,
    identity: [u8; 32],
}
impl HeadRef {
    pub(super) fn file(&self) -> &str {
        &self.file
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Catalogue {
    revision: u64,
    config: NamespaceConfig,
    objects: BTreeMap<String, HeadRef>,
}
#[derive(Clone)]
pub(super) struct Snapshot {
    catalogue: Catalogue,
    tag: ETag,
}
#[derive(Clone, Serialize, Deserialize)]
struct Floor {
    revision: u64,
    identity: Vec<u8>,
}
#[derive(Serialize, Deserialize)]
struct Checkpoint {
    floors: BTreeMap<String, Floor>,
}
fn next_revision(revision: u64) -> Result<u64> {
    revision
        .checked_add(1)
        .filter(|v| *v <= i64::MAX as u64)
        .ok_or_else(|| Error::invalid("Revision exhausted"))
}
fn rollback() -> Error {
    Error::new(
        "rollback_detected",
        "Storage metadata differs from this device's accepted history",
    )
}
fn object_id(text: &str) -> Result<[u8; 10]> {
    let id = c::unb32(text).map_err(|_| Error::integrity())?;
    let id: [u8; 10] = id.try_into().map_err(|_| Error::integrity())?;
    if c::b32(&id) != text {
        return Err(Error::integrity());
    }
    Ok(id)
}
impl NsKeys {
    /// Every object in the catalogue snapshot these keys were loaded with.
    pub(super) fn catalogue_entries(&self) -> Result<Vec<([u8; 10], HeadRef)>> {
        let Some(snapshot) = &self.snapshot else {
            return Ok(Vec::new());
        };
        snapshot
            .catalogue
            .objects
            .iter()
            .map(|(id, reference)| Ok((object_id(id)?, reference.clone())))
            .collect()
    }
}
impl Engine {
    fn observe_revision(
        &self,
        scope: &str,
        revision: u64,
        identity: &[u8],
        committed: bool,
    ) -> Result<()> {
        if revision > i64::MAX as u64 {
            return Err(Error::integrity());
        }
        let mut db = self.db.lock().map_err(|_| Error::internal())?;
        // An exact match linearizes at this WAL read, even if the auth
        // connection holds the writer lock. Recheck every miss under IMMEDIATE.
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM revisions WHERE locker=? AND scope=? AND revision=? AND identity=?)",
            params![self.locker_id, scope, revision as i64, identity],
            |row| row.get::<_,bool>(0),
        ).map_err(|_| Error::internal())? {
            return Ok(());
        }
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| Error::internal())?;
        let known = tx
            .query_row(
                "SELECT revision,identity FROM revisions WHERE locker=? AND scope=?",
                params![self.locker_id, scope],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, Vec<u8>>(1)?)),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                _ => Err(Error::internal()),
            })?;
        if let Some((last, digest)) = known {
            // A successful CAS reply can arrive after a later revision's reply.
            // It must never lower the floor, nor fail an already committed write.
            if revision < last {
                return if committed { Ok(()) } else { Err(rollback()) };
            }
            if revision == last {
                return if digest == identity {
                    Ok(())
                } else {
                    Err(rollback())
                };
            }
        }
        tx.execute("INSERT INTO revisions(locker,scope,revision,identity) VALUES (?,?,?,?) ON CONFLICT(locker,scope) DO UPDATE SET revision=excluded.revision,identity=excluded.identity",
            params![self.locker_id, scope, revision as i64, identity]).map_err(|_| Error::internal())?;
        tx.commit().map_err(|_| Error::internal())
    }
    async fn load_index(&self) -> Result<(Index, ETag, [u8; 32])> {
        let (bytes, tag) = self
            .backend
            .get("index/namespaces")
            .await
            .map_err(backend_error)?
            .ok_or_else(Error::integrity)?;
        let kind = f::inspect(&bytes).map_err(format_error)?.0;
        if kind != 4 && kind != 6 {
            return Err(Error::integrity());
        }
        let index: Index = f::read_record(kind, &self.locker_id, &self.account.index, &bytes)
            .map_err(format_error)?;
        if index.catalogues != (kind == 6) || (index.catalogues && index.revision == 0) {
            return Err(Error::integrity());
        }
        for (path, entry) in &index.namespaces {
            namespace_valid(path).map_err(|_| Error::integrity())?;
            if entry.ns_id != self.account.ns_id(path)
                || index.catalogues != entry.catalogue.is_some()
            {
                return Err(Error::integrity());
            }
            if let Some(root) = &entry.catalogue {
                let prefix = format!("ns/{}/c/r/", c::b32(&entry.ns_id));
                if !root
                    .strip_prefix(&prefix)
                    .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    return Err(Error::integrity());
                }
            }
        }
        // Revision zero is the pre-migration format, which did not promise
        // identity stability. A positive recorded floor still rejects it.
        let identity = if index.revision == 0 {
            [0; 32]
        } else {
            c::hash(&bytes)
        };
        Ok((index, tag, identity))
    }
    pub(super) async fn read_index(&self) -> Result<(Index, ETag)> {
        for attempt in 0..4 {
            let (index, tag, identity) = self.load_index().await?;
            match self.observe_revision("index/namespaces", index.revision, &identity, false) {
                Ok(()) => {
                    self.catalogue_format
                        .store(index.catalogues, std::sync::atomic::Ordering::Release);
                    return Ok((index, tag));
                }
                Err(e) if e.code == "rollback_detected" && attempt < 3 => continue,
                Err(e) => return Err(e),
            }
        }
        Err(rollback())
    }
    pub(super) async fn put_index(
        &self,
        index: &mut Index,
        tag: ETag,
    ) -> blob_backend::Result<ETag> {
        index.revision = next_revision(index.revision).map_err(|_| blob_backend::Error::Other)?;
        let bytes = f::record(
            if index.catalogues { 6 } else { 4 },
            &self.locker_id,
            &self.account.index,
            index,
            &mut OsEntropy,
        )
        .map_err(|_| blob_backend::Error::Other)?;
        let identity = c::hash(&bytes);
        let tag = self
            .backend
            .put("index/namespaces", bytes.into(), PutMode::IfMatch(tag))
            .await?;
        self.observe_revision("index/namespaces", index.revision, &identity, true)
            .map_err(|_| blob_backend::Error::Other)?;
        self.catalogue_format
            .store(index.catalogues, std::sync::atomic::Ordering::Release);
        Ok(tag)
    }
    pub fn catalogue_format(&self) -> bool {
        self.catalogue_format
            .load(std::sync::atomic::Ordering::Acquire)
    }
    pub(super) fn set_trusted(&self) -> Result<()> {
        self.db
            .lock()
            .map_err(|_| Error::internal())?
            .execute(
                "INSERT OR IGNORE INTO storage_trust(locker) VALUES (?)",
                params![self.locker_id],
            )
            .map_err(|_| Error::internal())?;
        Ok(())
    }
    pub fn storage_trusted(&self) -> Result<bool> {
        self.db
            .lock()
            .map_err(|_| Error::internal())?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM storage_trust WHERE locker=?)",
                params![self.locker_id],
                |r| r.get(0),
            )
            .map_err(|_| Error::internal())
    }
    pub(super) fn require_trusted(&self) -> Result<()> {
        if self.storage_trusted()? {
            Ok(())
        } else {
            Err(Error::new(
                "freshness_unverified",
                "Import a trusted checkpoint or run blob doctor --trust-storage before writing",
            ))
        }
    }
    pub async fn storage_format(&self) -> Result<u8> {
        Ok(if self.index().await?.0.catalogues {
            2
        } else {
            1
        })
    }
    pub(super) async fn finish_namespace(
        &self,
        path: &str,
        entry: &Namespace,
        bytes: &[u8],
    ) -> Result<NsKeys> {
        let mut keys = self.namespace_keys(path, entry, bytes)?;
        if keys.catalogue.is_some() {
            let (catalogue, tag) = self.catalogue(&keys).await?;
            keys.config = catalogue.config.clone();
            keys.snapshot = Some(Snapshot { catalogue, tag });
        }
        Ok(keys)
    }
    fn catalogue_ids(&self, ns: &[u8; 16], root: &str) -> Vec<u8> {
        [self.locker_id.as_slice(), ns.as_slice(), root.as_bytes()].concat()
    }
    pub(super) async fn create_catalogue(
        &self,
        ns: &[u8; 16],
        config: NamespaceConfig,
        objects: BTreeMap<String, HeadRef>,
    ) -> Result<String> {
        let root = format!(
            "ns/{}/c/r/{}",
            c::b32(ns),
            hex::encode(c::random::<16>(&mut OsEntropy).map_err(crypto_error)?)
        );
        let cat = Catalogue {
            revision: 1,
            config,
            objects,
        };
        let bytes = f::record(
            5,
            &self.catalogue_ids(ns, &root),
            &self.account.index,
            &cat,
            &mut OsEntropy,
        )
        .map_err(format_error)?;
        self.backend
            .put(&root, bytes.into(), PutMode::IfAbsent)
            .await
            .map_err(backend_error)?;
        Ok(root)
    }
    async fn catalogue(&self, keys: &NsKeys) -> Result<(Catalogue, ETag)> {
        let root = keys.catalogue.as_deref().ok_or_else(Error::integrity)?;
        for attempt in 0..4 {
            let (bytes, tag) = self
                .backend
                .get(root)
                .await
                .map_err(backend_error)?
                .ok_or_else(Error::integrity)?;
            let cat: Catalogue = f::read_record(
                5,
                &self.catalogue_ids(&keys.ns, root),
                &self.account.index,
                &bytes,
            )
            .map_err(format_error)?;
            if cat.revision == 0
                || cat.config.max_versions == 0
                || cat.config.max_versions > 10000
                || cat.config.max_object_size == 0
                || cat.config.max_object_size > f::MAX_SIZE
                || (cat.config.append_only && cat.config.default_ttl.is_some())
            {
                return Err(Error::integrity());
            }
            for (id, head) in &cat.objects {
                object_id(id)?;
                let prefix = format!("ns/{}/c/h/{id}/", c::b32(&keys.ns));
                if !head
                    .file
                    .strip_prefix(&prefix)
                    .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    return Err(Error::integrity());
                }
            }
            match self.observe_revision(root, cat.revision, &c::hash(&bytes), false) {
                Ok(()) => return Ok((cat, tag)),
                Err(e) if e.code == "rollback_detected" && attempt < 3 => continue,
                Err(e) => return Err(e),
            }
        }
        Err(rollback())
    }
    async fn commit_catalogue(&self, keys: &NsKeys, cat: &mut Catalogue, tag: ETag) -> Result<()> {
        self.require_trusted()?;
        let root = keys.catalogue.as_deref().ok_or_else(Error::integrity)?;
        cat.revision = next_revision(cat.revision)?;
        let bytes = f::record(
            5,
            &self.catalogue_ids(&keys.ns, root),
            &self.account.index,
            cat,
            &mut OsEntropy,
        )
        .map_err(format_error)?;
        let identity = c::hash(&bytes);
        self.backend
            .put(root, bytes.into(), PutMode::IfMatch(tag))
            .await
            .map_err(backend_error)?;
        self.observe_revision(root, cat.revision, &identity, true)
    }
    pub(super) async fn immutable_head(
        &self,
        keys: &NsKeys,
        obj: &[u8; 10],
        reference: &HeadRef,
    ) -> Result<Head> {
        let (bytes, _) = self
            .backend
            .get(&reference.file)
            .await
            .map_err(backend_error)?
            .ok_or_else(Error::integrity)?;
        if c::hash(&bytes) != reference.identity {
            return Err(Error::integrity());
        }
        let head: Head =
            f::read_record(2, &self.ids(keys, obj), &keys.head, &bytes).map_err(format_error)?;
        let prefix = format!("ns/{}/o/{}/", c::b32(&keys.ns), c::b32(obj));
        if head.current.version == 0
            || head.current.version > i64::MAX as u64
            || head
                .versions
                .first()
                .is_none_or(|v| v.version != head.current.version || v.file != head.current.file)
            || head
                .versions
                .windows(2)
                .any(|w| w[0].version <= w[1].version)
            || head.versions.iter().any(|v| !v.file.starts_with(&prefix))
        {
            return Err(Error::integrity());
        }
        Ok(head)
    }
    async fn upload_head(&self, keys: &NsKeys, obj: &[u8; 10], head: &Head) -> Result<HeadRef> {
        let file = format!(
            "ns/{}/c/h/{}/{}",
            c::b32(&keys.ns),
            c::b32(obj),
            hex::encode(c::random::<16>(&mut OsEntropy).map_err(crypto_error)?)
        );
        let bytes = f::record(2, &self.ids(keys, obj), &keys.head, head, &mut OsEntropy)
            .map_err(format_error)?;
        let identity = c::hash(&bytes);
        self.backend
            .put(&file, bytes.into(), PutMode::IfAbsent)
            .await
            .map_err(backend_error)?;
        Ok(HeadRef { file, identity })
    }
    pub(super) async fn catalogue_head(
        &self,
        keys: &NsKeys,
        obj: &[u8; 10],
    ) -> Result<Option<(Head, ETag)>> {
        let snapshot = keys.snapshot.as_ref().ok_or_else(Error::integrity)?;
        let cat = &snapshot.catalogue;
        let tag = snapshot.tag.clone();
        match cat.objects.get(&c::b32(obj)) {
            Some(reference) => Ok(Some((
                self.immutable_head(keys, obj, reference).await?,
                tag,
            ))),
            None => Ok(None),
        }
    }
    pub(super) async fn list_catalogue(
        &self,
        ns: &str,
        keys: &NsKeys,
        include_deleted: bool,
    ) -> Result<Vec<(String, Head)>> {
        let cat = &keys
            .snapshot
            .as_ref()
            .ok_or_else(Error::integrity)?
            .catalogue;
        // Every member is loaded; a missing reference fails the whole listing.
        let append_only = cat.config.append_only;
        let mut out = stream::iter(cat.objects.clone())
            .map(move |(id, reference)| async move {
                let head = self
                    .immutable_head(keys, &object_id(&id)?, &reference)
                    .await?;
                if include_deleted
                    || (!head.current.meta.deleted && (append_only || !expired(&head.current.meta)))
                {
                    Ok(Some((format!("blob://{ns}/blb_{id}"), head)))
                } else {
                    Ok(None)
                }
            })
            .buffered(8)
            .try_collect::<Vec<_>>()
            .await?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        out.sort_by(|a, b| {
            b.1.current
                .meta
                .created_at
                .cmp(&a.1.current.meta.created_at)
                .then_with(|| a.0.cmp(&b.0))
        });
        Ok(out)
    }
    pub(super) async fn configure_catalogue(
        &self,
        keys: &NsKeys,
        config: NamespaceConfig,
    ) -> Result<()> {
        self.require_trusted()?;
        for attempt in 0..32 {
            let (mut cat, tag) = self.catalogue(keys).await?;
            cat.config = config.clone();
            match self.commit_catalogue(keys, &mut cat, tag).await {
                Ok(()) => return Ok(()),
                Err(e) if e.code == "conflict" => backoff(attempt).await,
                Err(e) => return Err(e),
            }
        }
        Err(Error::conflict(0))
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn write_catalogue(
        &self,
        ns: &str,
        name: &str,
        pt: &[u8],
        options: PutOptions,
        writer: &str,
        kind: WriteKind,
        keys: &NsKeys,
    ) -> Result<Object> {
        let deleted = matches!(kind, WriteKind::Delete);
        self.require_trusted()?;
        let obj = c::id::<10>(&keys.names, b"obj\0", name);
        let id = c::b32(&obj);
        for attempt in 0..64 {
            let (mut cat, tag) = if attempt == 0 {
                let snapshot = keys.snapshot.as_ref().ok_or_else(Error::integrity)?;
                (snapshot.catalogue.clone(), snapshot.tag.clone())
            } else {
                self.catalogue(keys).await?
            };
            let previous = match cat.objects.get(&id) {
                Some(r) => Some(self.immutable_head(keys, &obj, r).await?),
                None => None,
            };
            let current = previous.as_ref().map_or(0, |h| h.current.version);
            if options.if_version.is_some_and(|v| v != current) {
                return Err(Error::conflict(current));
            }
            if pt.len() > cat.config.max_object_size {
                return Err(Error::new(
                    "too_large",
                    "Object exceeds namespace size limit",
                ));
            }
            if cat.config.append_only && (!matches!(kind, WriteKind::Put) || options.ttl.is_some())
            {
                return Err(Error::new(
                    "forbidden",
                    "Append-only content cannot be deleted or expire",
                ));
            }
            if cat.config.append_only
                && previous
                    .as_ref()
                    .is_some_and(|h| h.versions.len() >= cat.config.max_versions)
            {
                return Err(Error::new(
                    "retention_limit",
                    "Append-only history limit reached; increase max_versions or use a new object",
                ));
            }
            let expiry = if cat.config.append_only || deleted {
                None
            } else {
                expires(options.ttl.as_deref().or(cat.config.default_ttl.as_deref()))?
            };
            let ver = next_revision(current)?;
            let meta = Meta {
                name: name.into(),
                content_type: options.content_type.clone().unwrap_or_else(|| {
                    if name.ends_with(".md") {
                        "text/markdown"
                    } else if std::str::from_utf8(pt).is_ok() {
                        "text/plain"
                    } else {
                        "application/octet-stream"
                    }
                    .into()
                }),
                plaintext_len: pt.len() as u64,
                sha256: c::hash(pt),
                created_at: now(),
                written_by: writer.into(),
                tags: options.tags.clone(),
                meta: options.meta.clone(),
                approx_tokens: std::str::from_utf8(pt)
                    .ok()
                    .map(|_| (pt.len() as u64).div_ceil(4)),
                expires_at: expiry,
                deleted,
            };
            // Each application retry uses new files. A GC barrier may have
            // selected a previous attempt's orphan uploads for deletion.
            let file = format!(
                "ns/{}/o/{id}/{ver:020}-{}",
                c::b32(&keys.ns),
                hex::encode(c::random::<16>(&mut OsEntropy).map_err(crypto_error)?)
            );
            let loc = Location {
                locker: self.locker_id,
                ns: keys.ns,
                obj,
                version: ver,
            };
            let bytes =
                f::version(loc, &keys.wrap, &meta, pt, &mut OsEntropy).map_err(format_error)?;
            self.backend
                .put(&file, bytes.into(), PutMode::IfAbsent)
                .await
                .map_err(backend_error)?;
            let entry = Entry {
                version: ver,
                file,
                meta,
            };
            let mut versions = previous.map_or_else(Vec::new, |h| h.versions);
            versions.insert(0, entry.clone());
            let max = cat.config.max_versions;
            // Unknown pins only postpone pruning; they never fail the write.
            if !cat.config.append_only
                && pins::prune_due(versions.len(), max, ver)
                && let Ok(pins) = self.checkpoint_pins().await
            {
                pins::prune(&mut versions, max, &pins.versions(ns, &obj));
            }
            let head = Head {
                current: entry.clone(),
                versions,
            };
            let reference = self.upload_head(keys, &obj, &head).await?;
            cat.objects.insert(id.clone(), reference);
            match self.commit_catalogue(keys, &mut cat, tag).await {
                Ok(()) => {
                    return Ok(Object {
                        uri: format!("blob://{ns}/blb_{id}"),
                        entry,
                        content: Vec::new(),
                    });
                }
                Err(e) if e.code == "conflict" => backoff(attempt).await,
                Err(e) => return Err(e),
            }
        }
        Err(Error::conflict(0))
    }
    /// Offline migration: stop every writer/GC and retain a full backup first.
    /// Existing payload bytes and legacy heads are never rewritten or removed.
    pub async fn migrate_catalogues(&self) -> Result<()> {
        let (mut index, tag) = self.index().await?;
        if index.catalogues {
            return Ok(());
        }
        if index.namespaces.values().any(|n| n.nsk_mac.is_none()) {
            return Err(Error::invalid("Migrate namespace keys first"));
        }
        for (path, entry) in &mut index.namespaces {
            let ns: [u8; 16] = entry
                .ns_id
                .as_slice()
                .try_into()
                .map_err(|_| Error::integrity())?;
            let keys = self.namespace(path, false).await?;
            let mut objects = BTreeMap::new();
            for (uri, head) in self.list(path, true).await? {
                let r = ObjectRef::uri(&uri)?;
                let obj = r.id.ok_or_else(Error::integrity)?;
                for version in &head.versions {
                    let mut version_ref = r.clone();
                    version_ref.version = Some(version.version);
                    self.get(&version_ref, true, None).await?;
                }
                objects.insert(c::b32(&obj), self.upload_head(&keys, &obj, &head).await?);
            }
            // A legacy LIST cannot establish unseen completeness. It must at
            // least contain every object this device previously observed.
            let seen: Vec<Vec<u8>> = {
                let db = self.db.lock().map_err(|_| Error::internal())?;
                let mut stmt = db
                    .prepare("SELECT obj FROM seen WHERE locker=? AND ns=? AND version>0")
                    .map_err(|_| Error::internal())?;
                stmt.query_map(params![self.locker_id, ns], |r| r.get(0))
                    .map_err(|_| Error::internal())?
                    .collect::<std::result::Result<_, _>>()
                    .map_err(|_| Error::internal())?
            };
            if seen.iter().any(|id| !objects.contains_key(&c::b32(id))) {
                return Err(Error::integrity());
            }
            entry.catalogue = Some(
                self.create_catalogue(&ns, entry.config.clone(), objects)
                    .await?,
            );
        }
        index.catalogues = true;
        self.put_index(&mut index, tag)
            .await
            .map_err(backend_error)?;
        self.set_trusted()
    }
    /// Explicit trusted bootstrap. A recovery phrase alone has no freshness anchor.
    pub async fn trust_storage(&self) -> Result<()> {
        if !self.index().await?.0.catalogues {
            return Err(Error::invalid("Migrate catalogues first"));
        }
        for path in self.index().await?.0.namespaces.keys() {
            self.list(path, true).await?;
        }
        self.set_trusted()
    }
    pub async fn export_checkpoint(&self) -> Result<Vec<u8>> {
        self.require_trusted()?;
        for _ in 0..16 {
            let (index, tag) = self.index().await?;
            if !index.catalogues {
                return Err(Error::invalid("Migrate catalogues first"));
            }
            let mut scopes = BTreeSet::from(["index/namespaces".to_owned()]);
            for path in index.namespaces.keys() {
                let keys = self.namespace(path, false).await?;
                scopes.insert(keys.catalogue.ok_or_else(Error::integrity)?);
            }
            if self.index().await?.1 != tag {
                continue;
            }
            // Freeze the local observations while copying them. Another engine
            // sharing this cache may have observed a newer namespace index.
            let floors = {
                let mut db = self.db.lock().map_err(|_| Error::internal())?;
                let tx = db.transaction().map_err(|_| Error::internal())?;
                let revision: i64 = tx.query_row("SELECT revision FROM revisions WHERE locker=? AND scope='index/namespaces'", params![self.locker_id], |r| r.get(0)).map_err(|_| Error::internal())?;
                if revision as u64 != index.revision {
                    continue;
                }
                let floors = scopes.into_iter().map(|scope| {
                    let floor = tx.query_row("SELECT revision,identity FROM revisions WHERE locker=? AND scope=?", params![self.locker_id,scope], |r| Ok(Floor {revision:r.get::<_,i64>(0)? as u64,identity:r.get(1)?})).map_err(|_| Error::internal())?;
                    Ok((scope,floor))
                }).collect::<Result<BTreeMap<_,_>>>()?;
                tx.commit().map_err(|_| Error::internal())?;
                floors
            };
            return f::record(
                7,
                &self.locker_id,
                &self.account.index,
                &Checkpoint { floors },
                &mut OsEntropy,
            )
            .map_err(format_error);
        }
        Err(Error::conflict(0))
    }
    pub async fn import_checkpoint(&self, bytes: &[u8]) -> Result<()> {
        let checkpoint: Checkpoint =
            f::read_record(7, &self.locker_id, &self.account.index, bytes).map_err(format_error)?;
        if !checkpoint.floors.contains_key("index/namespaces") {
            return Err(Error::integrity());
        }
        // Import floors before reading storage. A failed import leaves stricter
        // floors in place and never grants trust to an older snapshot.
        for (scope, floor) in checkpoint.floors {
            if floor.revision == 0 || floor.revision > i64::MAX as u64 || floor.identity.len() != 32
            {
                return Err(Error::integrity());
            }
            self.observe_revision(&scope, floor.revision, &floor.identity, true)?;
        }
        self.trust_storage().await
    }
    /// Accept a whole older backup explicitly, never as an automatic retry.
    /// Quiesce users of this locker/cache and reopen other Engine instances afterward.
    pub async fn accept_storage_backup(&self) -> Result<()> {
        // Authenticate the chosen backup before resetting any local trust state.
        // Only this explicit administrative path skips the revision floor.
        let (index, _, _) = self.load_index().await?;
        let retained: BTreeSet<Vec<u8>> =
            index.namespaces.values().map(|n| n.ns_id.clone()).collect();
        let mut db = self.db.lock().map_err(|_| Error::internal())?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| Error::internal())?;
        for table in ["revisions", "seen", "storage_trust"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE locker=?"),
                params![self.locker_id],
            )
            .map_err(|_| Error::internal())?;
        }
        // A backup can predate a namespace. Its deterministic ID may be created
        // again with a new key; keep pins only for namespaces in this backup.
        let namespaces = {
            let mut statement = tx
                .prepare("SELECT ns FROM ns_pins WHERE locker=?")
                .map_err(|_| Error::internal())?;
            statement
                .query_map(params![self.locker_id], |r| r.get::<_, Vec<u8>>(0))
                .map_err(|_| Error::internal())?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| Error::internal())?
        };
        for ns in namespaces {
            if !retained.contains(&ns) {
                tx.execute(
                    "DELETE FROM ns_pins WHERE locker=? AND ns=?",
                    params![self.locker_id, ns],
                )
                .map_err(|_| Error::internal())?;
            }
        }
        // Creator receipts also cover keyrings uploaded before index publication.
        // Retain them so this device can resume an interrupted creation.
        tx.commit().map_err(|_| Error::internal())?;
        drop(db);
        self.heads.lock().map_err(|_| Error::internal())?.clear();
        self.pinned
            .lock()
            .map_err(|_| Error::internal())?
            .retain(|ns, _| retained.contains(ns.as_slice()));
        Ok(())
    }
    pub(super) async fn gc_catalogues(&self) -> Result<serde_json::Value> {
        self.require_trusted()?;
        let mut tombstoned = 0;
        let mut pruned = 0;
        for ns in self.index().await?.0.namespaces.keys() {
            let keys = self.namespace(ns, false).await?;
            for (_, head) in self.list_catalogue(ns, &keys, true).await? {
                if !head.current.meta.deleted && expired(&head.current.meta) {
                    match self
                        .write_catalogue(
                            ns,
                            &head.current.meta.name,
                            b"",
                            PutOptions {
                                if_version: Some(head.current.version),
                                ..Default::default()
                            },
                            "gc",
                            WriteKind::Delete,
                            &keys,
                        )
                        .await
                    {
                        Ok(_) => tombstoned += 1,
                        Err(e) if e.code == "conflict" || e.code == "forbidden" => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            for attempt in 0..32 {
                let (mut cat, tag) = self.catalogue(&keys).await?;
                let prefix = format!("ns/{}/", c::b32(&keys.ns));
                let mut candidates =
                    blob_backend::all(self.backend.as_ref(), &format!("{prefix}o/"))
                        .await
                        .map_err(backend_error)?;
                candidates.extend(
                    blob_backend::all(self.backend.as_ref(), &format!("{prefix}c/h/"))
                        .await
                        .map_err(backend_error)?,
                );
                let mut live = BTreeSet::new();
                let mut pins = None;
                let keys_ref = &keys;
                let heads = stream::iter(cat.objects.clone())
                    .map(|(id, reference)| async move {
                        let obj = object_id(&id)?;
                        let head = self.immutable_head(keys_ref, &obj, &reference).await?;
                        Ok::<_, Error>((obj, head))
                    })
                    .buffered(8)
                    .try_collect::<Vec<_>>()
                    .await?;
                // Same map, same order: each head belongs to its reference.
                for (reference, (obj, mut head)) in cat.objects.values_mut().zip(heads) {
                    if !cat.config.append_only {
                        let old_tombstone = head.current.meta.deleted
                            && OffsetDateTime::parse(&head.current.meta.created_at, &Rfc3339)
                                .is_ok_and(|t| (OffsetDateTime::now_utc() - t).whole_days() >= 30);
                        let max = cat.config.max_versions;
                        let dropped = if old_tombstone {
                            // A deleted object is purged after 30 days, pinned or not.
                            pins::prune(&mut head.versions, 1, &BTreeSet::new())
                        } else if head.versions.len() > max {
                            if pins.is_none() {
                                pins = Some(self.checkpoint_pins().await);
                            }
                            // Unknown pins postpone pruning until the next run.
                            matches!(&pins, Some(Ok(pins))
                                if pins::prune(&mut head.versions, max, &pins.versions(ns, &obj)))
                        } else {
                            false
                        };
                        if dropped {
                            *reference = self.upload_head(&keys, &obj, &head).await?;
                        }
                    }
                    live.insert(reference.file.clone());
                    live.extend(head.versions.into_iter().map(|v| v.file));
                }
                // Barrier: all writers based on the pre-LIST root must lose CAS.
                // A retry uploads fresh IDs, so none can publish a candidate.
                match self.commit_catalogue(&keys, &mut cat, tag).await {
                    Ok(()) => {}
                    Err(e) if e.code == "conflict" && attempt < 31 => {
                        backoff(attempt).await;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
                for file in candidates {
                    if !(file.key.starts_with(&format!("{prefix}o/"))
                        || file.key.starts_with(&format!("{prefix}c/h/")))
                    {
                        return Err(Error::integrity());
                    }
                    if !live.contains(&file.key)
                        && OffsetDateTime::now_utc().unix_timestamp().max(0) as u64
                            > file.modified.saturating_add(3600)
                    {
                        self.backend
                            .delete(&file.key)
                            .await
                            .map_err(backend_error)?;
                        pruned += 1;
                    }
                }
                break;
            }
        }
        Ok(serde_json::json!({"tombstoned":tombstoned,"pruned":pruned}))
    }
}
