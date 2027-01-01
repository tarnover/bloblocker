//! Encrypted object engine. Authorization is applied by lockerd before these operations.
mod catalogue;
mod pins;
use blob_backend::{Backend, ETag, PutMode};
use blob_crypto::{self as c, Account, OsEntropy, Secret};
use blob_format::{self as f, Entry, Head, Index, Location, Meta, Namespace, NamespaceConfig};
use blob_ipc::{Error, Result};
use futures_util::{StreamExt, TryStreamExt, stream};
pub use pins::CHECKPOINT_TYPE;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex, Weak},
};
use time::{Duration, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};
pub fn backend_error(e: blob_backend::Error) -> Error {
    match e {
        blob_backend::Error::NotFound => Error::new("not_found", "Object not found"),
        blob_backend::Error::PreconditionFailed => Error::conflict(0),
        _ => Error::new("backend_unavailable", "Storage operation failed"),
    }
}
pub fn format_error(e: f::Error) -> Error {
    match e {
        f::Error::UnsupportedSuite => {
            Error::new("unsupported_suite", "Unknown cryptographic suite")
        }
        f::Error::UnsupportedFormat => Error::new("invalid_argument", "Unsupported storage format"),
        _ => Error::integrity(),
    }
}
fn crypto_error(_: c::Error) -> Error {
    Error::internal()
}
pub fn now() -> String {
    timestamp(OffsetDateTime::now_utc())
}
pub fn namespace_valid(ns: &str) -> Result<()> {
    let seg: Vec<_> = ns.split('/').collect();
    if seg.is_empty()
        || seg.len() > 8
        || seg.iter().any(|s| {
            s.is_empty()
                || s.len() > 64
                || s.starts_with("blb_")
                || !s.as_bytes()[0].is_ascii_lowercase() && !s.as_bytes()[0].is_ascii_digit()
                || s.bytes().any(|b| {
                    !b.is_ascii_lowercase()
                        && !b.is_ascii_digit()
                        && b != b'.'
                        && b != b'_'
                        && b != b'-'
                })
        })
    {
        return Err(Error::invalid(
            "Namespace must have 1–8 lowercase path segments",
        ));
    }
    Ok(())
}
pub fn name_valid(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
        Err(Error::invalid(
            "Object name must be 1–512 UTF-8 bytes without control characters",
        ))
    } else {
        Ok(())
    }
}
fn timestamp(value: OffsetDateTime) -> String {
    value
        .to_offset(UtcOffset::UTC)
        .format(time::macros::format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .expect("fixed timestamp format")
}
fn ttl_duration(value: &str) -> Result<Duration> {
    use fundu::{CustomDurationParser, CustomTimeUnit, TimeUnit::*};
    if !value.chars().any(|c| c.is_alphabetic()) || value.trim_start().starts_with(['-', '+']) {
        return Err(Error::invalid(
            "TTL requires a nonnegative duration with units",
        ));
    }
    let parser = CustomDurationParser::builder()
        .time_units(&[
            CustomTimeUnit::new(NanoSecond, &["nanos", "nsec", "ns"], None),
            CustomTimeUnit::new(MicroSecond, &["usec", "us", "µs"], None),
            CustomTimeUnit::new(MilliSecond, &["millis", "msec", "ms"], None),
            CustomTimeUnit::new(Second, &["seconds", "second", "secs", "sec", "s"], None),
            CustomTimeUnit::new(Minute, &["minutes", "minute", "min", "mins", "m"], None),
            CustomTimeUnit::new(Hour, &["hours", "hour", "hr", "hrs", "h"], None),
            CustomTimeUnit::new(Day, &["days", "day", "d"], None),
            CustomTimeUnit::new(Week, &["weeks", "week", "wk", "wks", "w"], None),
            CustomTimeUnit::new(
                Second,
                &["months", "month", "M"],
                Some(fundu::Multiplier(2_630_016, 0)),
            ),
            CustomTimeUnit::new(Year, &["years", "year", "yr", "yrs", "y"], None),
        ])
        .disable_exponent()
        .disable_infinity()
        .allow_time_unit_delimiter()
        .parse_multiple(None)
        .build();
    let value: std::time::Duration = parser
        .parse(value)
        .map_err(|_| Error::invalid("TTL must be a duration or RFC 3339 timestamp"))?
        .try_into()
        .map_err(|_| Error::invalid("TTL too large"))?;
    Duration::try_from(value).map_err(|_| Error::invalid("TTL too large"))
}
pub fn expires(ttl: Option<&str>) -> Result<Option<String>> {
    ttl.map(|value| {
        if let Ok(date) = OffsetDateTime::parse(value, &Rfc3339) {
            return Ok(timestamp(date));
        }
        OffsetDateTime::now_utc()
            .checked_add(ttl_duration(value)?)
            .map(timestamp)
            .ok_or_else(|| Error::invalid("TTL too large"))
    })
    .transpose()
}
/// Longest accepted content type. Listings return it, so it must stay small.
pub const MAX_CONTENT_TYPE: usize = 255;
pub fn expired(meta: &Meta) -> bool {
    meta.expires_at.as_ref().is_some_and(|value| {
        OffsetDateTime::parse(value, &Rfc3339)
            .map_or(true, |date| date <= OffsetDateTime::now_utc())
    })
}

#[derive(Default, Clone, Deserialize, Serialize)]
pub struct PutOptions {
    pub content_type: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub meta: BTreeMap<String, String>,
    pub ttl: Option<String>,
    pub if_version: Option<u64>,
}
#[derive(Clone)]
pub struct ObjectRef {
    pub namespace: String,
    pub name: Option<String>,
    pub id: Option<[u8; 10]>,
    pub version: Option<u64>,
}
impl ObjectRef {
    pub fn named(namespace: &str, name: &str) -> Self {
        Self {
            namespace: namespace.into(),
            name: Some(name.into()),
            id: None,
            version: None,
        }
    }
    pub fn uri(uri: &str) -> Result<Self> {
        let s = uri
            .strip_prefix("blob://")
            .ok_or_else(|| Error::invalid("Expected blob:// URI"))?;
        let (ns, id) = s
            .rsplit_once('/')
            .ok_or_else(|| Error::invalid("Invalid blob URI"))?;
        namespace_valid(ns)?;
        let (id, version) = if let Some((id, v)) = id.split_once('@') {
            (
                id,
                Some(
                    v.parse::<u64>()
                        .map_err(|_| Error::invalid("Invalid version"))?,
                ),
            )
        } else {
            (id, None)
        };
        if version == Some(0) {
            return Err(Error::invalid("Version starts at 1"));
        }
        let raw = c::unb32(
            id.strip_prefix("blb_")
                .ok_or_else(|| Error::invalid("Invalid object ID"))?,
        )
        .map_err(|_| Error::invalid("Invalid object ID"))?;
        Ok(Self {
            namespace: ns.into(),
            name: None,
            id: Some(
                raw.try_into()
                    .map_err(|_| Error::invalid("Invalid object ID length"))?,
            ),
            version,
        })
    }
}
pub struct Object {
    pub uri: String,
    pub entry: Entry,
    pub content: Vec<u8>,
}
struct NsKeys {
    ns: [u8; 16],
    names: Secret,
    head: Secret,
    wrap: Secret,
    config: NamespaceConfig,
    catalogue: Option<String>,
    snapshot: Option<catalogue::Snapshot>,
}
type HeadCache = HashMap<String, (ETag, Head)>;
type ObservationLocks = HashMap<([u8; 16], [u8; 10]), Weak<tokio::sync::Mutex<()>>>;
type NamespaceWriteLocks = HashMap<[u8; 16], Weak<tokio::sync::Mutex<()>>>;
pub type StatResult = Result<(String, Head)>;
pub struct Engine {
    pub backend: Arc<dyn Backend>,
    account: Account,
    pub locker_id: [u8; 16],
    catalogue_format: std::sync::atomic::AtomicBool,
    db: Mutex<Connection>,
    heads: Mutex<HeadCache>,
    observations: Mutex<ObservationLocks>,
    namespace_writes: Mutex<NamespaceWriteLocks>,
    /// Namespaces whose authenticated key this process already compared
    /// against the device's local pin.
    pinned: Mutex<BTreeMap<[u8; 16], [u8; 32]>>,
    pins: Mutex<Arc<pins::Pins>>,
}
#[derive(Clone, Copy)]
enum WriteKind {
    Put,
    Delete,
    Restore,
}
impl Engine {
    pub async fn init(backend: Arc<dyn Backend>, master: &[u8; 32], cache: &Path) -> Result<Self> {
        let id = c::random(&mut OsEntropy).map_err(crypto_error)?;
        Self::init_with_id(backend, master, cache, id).await
    }
    pub async fn init_with_id(
        backend: Arc<dyn Backend>,
        master: &[u8; 32],
        cache: &Path,
        id: [u8; 16],
    ) -> Result<Self> {
        Self::init_format(backend, master, cache, id, true).await
    }
    /// Legacy fixture creation for compatibility checks. New lockers use `init`.
    #[doc(hidden)]
    pub async fn init_legacy(
        backend: Arc<dyn Backend>,
        master: &[u8; 32],
        cache: &Path,
    ) -> Result<Self> {
        let id = c::random(&mut OsEntropy).map_err(crypto_error)?;
        Self::init_format(backend, master, cache, id, false).await
    }
    async fn init_format(
        backend: Arc<dyn Backend>,
        master: &[u8; 32],
        cache: &Path,
        id: [u8; 16],
        catalogues: bool,
    ) -> Result<Self> {
        if backend.describe().kind == "s3" {
            blob_backend::probe(
                backend.as_ref(),
                &format!(
                    "probe/{}",
                    hex::encode(c::random::<16>(&mut OsEntropy).map_err(crypto_error)?)
                ),
            )
            .await
            .map_err(backend_error)?;
        }
        let account = Account::new(master);
        let locker = f::Locker::new(&account, id, now(), &mut OsEntropy).map_err(format_error)?;
        let engine = Self::from_account(backend.clone(), account, id, cache)?;
        let account = &engine.account;
        backend
            .put(
                "locker.json",
                serde_json::to_vec_pretty(&locker)
                    .map_err(|_| Error::internal())?
                    .into(),
                PutMode::IfAbsent,
            )
            .await
            .map_err(backend_error)?;
        // Keep a recoverable empty index if initialization is interrupted. The
        // final CAS must not overwrite changes from a concurrent recovery.
        let mut index = Index {
            revision: u64::from(catalogues),
            catalogues,
            ..Default::default()
        };
        let empty = f::record(
            if catalogues { 6 } else { 4 },
            &id,
            &account.index,
            &index,
            &mut OsEntropy,
        )
        .map_err(format_error)?;
        let index_tag = backend
            .put("index/namespaces", empty.into(), PutMode::IfAbsent)
            .await
            .map_err(backend_error)?;
        // Prepare independent keyrings, then publish all default namespaces once.
        let mut keyrings = Vec::new();
        let mut initial_keys = BTreeMap::new();
        for path in [
            "memory/preferences",
            "memory/decisions",
            "memory/knowledge",
            "memory/conversations",
            "projects",
            "agents",
            "checkpoints",
            "artifacts",
            "temporary",
        ] {
            let ns = account.ns_id(path);
            let nsk = Secret::new(c::random(&mut OsEntropy).map_err(crypto_error)?);
            let bytes =
                f::keyring(account, &id, &ns, &nsk, &mut OsEntropy).map_err(format_error)?;
            let mac = f::nsk_mac(account, &id, &ns, &nsk);
            if catalogues {
                initial_keys.insert(ns, mac);
            } else {
                engine.remember_creation(&ns, &mac)?;
            }
            keyrings.push((format!("ns/{}/keyring", c::b32(&ns)), bytes));
            index.namespaces.insert(
                path.into(),
                Namespace {
                    ns_id: ns.to_vec(),
                    created_at: now(),
                    config: NamespaceConfig {
                        default_ttl: (path == "temporary").then(|| "7d".into()),
                        ..Default::default()
                    },
                    nsk_mac: Some(mac),
                    catalogue: None,
                },
            );
        }
        if catalogues {
            // Persist creator receipts together before publishing any keyring.
            // An interrupted setup can still identify its own uploads.
            engine.remember_initial_keys(&initial_keys, false)?;
        }
        stream::iter(keyrings)
            .map(|(key, bytes)| {
                let backend = &backend;
                async move {
                    backend
                        .put(&key, bytes.into(), PutMode::IfAbsent)
                        .await
                        .map_err(backend_error)
                }
            })
            .buffer_unordered(8)
            .try_collect::<Vec<_>>()
            .await?;
        if catalogues {
            // Fresh namespaces are empty: create their roots directly rather
            // than publishing a legacy index and scanning it for migration.
            let roots = stream::iter(index.namespaces.clone())
                .map(|(path, entry)| {
                    let engine = &engine;
                    async move {
                        let root = engine
                            .create_catalogue(
                                &engine.account.ns_id(&path),
                                entry.config.clone(),
                                BTreeMap::new(),
                            )
                            .await?;
                        Ok::<_, Error>((path, root))
                    }
                })
                .buffer_unordered(8)
                .try_collect::<Vec<_>>()
                .await?;
            for (path, root) in roots {
                index
                    .namespaces
                    .get_mut(&path)
                    .ok_or_else(Error::internal)?
                    .catalogue = Some(root);
            }
            // Pin only successfully uploaded keys. A failed upload must still
            // permit recovery to create a new key at an unused address.
            engine.remember_initial_keys(&initial_keys, true)?;
            engine
                .put_index(&mut index, index_tag)
                .await
                .map_err(backend_error)?;
        } else {
            let bytes =
                f::record(4, &id, &account.index, &index, &mut OsEntropy).map_err(format_error)?;
            backend
                .put(
                    "index/namespaces",
                    bytes.into(),
                    PutMode::IfMatch(index_tag),
                )
                .await
                .map_err(backend_error)?;
        }
        engine.set_trusted()?;
        Ok(engine)
    }
    pub async fn open(backend: Arc<dyn Backend>, master: &[u8; 32], cache: &Path) -> Result<Self> {
        let (b, _) = backend
            .get("locker.json")
            .await
            .map_err(backend_error)?
            .ok_or_else(|| Error::new("not_found", "No locker at backend"))?;
        let locker: f::Locker = serde_json::from_slice(&b).map_err(|_| Error::integrity())?;
        let account = Account::new(master);
        let id = locker.verify(&account).map_err(format_error)?;
        let engine = Self::from_account(backend, account, id, cache)?;
        // Keep administration available when the local floor rejects a backup.
        // Every data operation still reads and checks the index independently.
        match engine.migrate_namespace_keys(false).await {
            Ok(_) => {}
            Err(e) if e.code == "rollback_detected" => {}
            Err(e) => return Err(e),
        }
        Ok(engine)
    }
    fn from_account(
        backend: Arc<dyn Backend>,
        account: Account,
        id: [u8; 16],
        cache: &Path,
    ) -> Result<Self> {
        let db = Connection::open(cache).map_err(|_| Error::internal())?;
        db.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| Error::internal())?;
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS seen (locker BLOB NOT NULL, ns BLOB NOT NULL, obj BLOB NOT NULL, version INTEGER NOT NULL, PRIMARY KEY(locker,ns,obj)); CREATE TABLE IF NOT EXISTS ns_pins (locker BLOB NOT NULL, ns BLOB NOT NULL, mac BLOB NOT NULL, PRIMARY KEY(locker,ns)); CREATE TABLE IF NOT EXISTS ns_creations (locker BLOB NOT NULL, ns BLOB NOT NULL, mac BLOB NOT NULL, PRIMARY KEY(locker,ns,mac));").map_err(|_|Error::internal())?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS revisions (locker BLOB NOT NULL, scope TEXT NOT NULL, revision INTEGER NOT NULL, identity BLOB NOT NULL, PRIMARY KEY(locker,scope)); CREATE TABLE IF NOT EXISTS storage_trust (locker BLOB PRIMARY KEY);").map_err(|_| Error::internal())?;
        Ok(Self {
            backend,
            account,
            locker_id: id,
            catalogue_format: std::sync::atomic::AtomicBool::new(false),
            db: Mutex::new(db),
            heads: Mutex::new(HashMap::new()),
            observations: Mutex::new(HashMap::new()),
            namespace_writes: Mutex::new(HashMap::new()),
            pinned: Mutex::new(BTreeMap::new()),
            pins: Mutex::default(),
        })
    }
    async fn index(&self) -> Result<(Index, ETag)> {
        self.read_index().await
    }
    pub async fn namespace_names(&self) -> Result<Vec<String>> {
        Ok(self.index().await?.0.namespaces.into_keys().collect())
    }
    pub async fn namespace_config(&self, path: &str) -> Result<Option<NamespaceConfig>> {
        if !self.index().await?.0.namespaces.contains_key(path) {
            return Ok(None);
        }
        Ok(Some(self.namespace(path, false).await?.config))
    }
    pub async fn namespaces(&self) -> Result<BTreeMap<String, Namespace>> {
        let mut namespaces = self.index().await?.0.namespaces;
        for (path, entry) in &mut namespaces {
            if entry.catalogue.is_some() {
                let keys = self.namespace(path, false).await?;
                entry.config = keys.config;
            }
        }
        Ok(namespaces)
    }
    async fn namespace(&self, path: &str, create: bool) -> Result<NsKeys> {
        namespace_valid(path)?;
        let ns = self.account.ns_id(path);
        let key = format!("ns/{}/keyring", c::b32(&ns));
        // Both addresses are already known. Still fetch and authenticate the
        // current index and keyring on every operation; never cache stale policy.
        let ((mut index, mut tag), mut keyring) = tokio::try_join!(self.index(), async {
            self.backend.get(&key).await.map_err(backend_error)
        })?;
        if !index.namespaces.contains_key(path) {
            if !create {
                return Err(Error::new("not_found", "Namespace not found"));
            }
            if index.catalogues {
                self.require_trusted()?;
            }
            let nsk = Secret::new(c::random(&mut OsEntropy).map_err(crypto_error)?);
            let b = f::keyring(&self.account, &self.locker_id, &ns, &nsk, &mut OsEntropy)
                .map_err(format_error)?;
            let generated_mac = f::nsk_mac(&self.account, &self.locker_id, &ns, &nsk);
            // Persist the creator's receipt before upload, including ambiguous failures.
            self.remember_creation(&ns, &generated_mac)?;
            let mac = match self.backend.put(&key, b.into(), PutMode::IfAbsent).await {
                Ok(_) => generated_mac,
                Err(blob_backend::Error::PreconditionFailed) => {
                    let (bytes, _) = self
                        .backend
                        .get(&key)
                        .await
                        .map_err(backend_error)?
                        .ok_or_else(Error::integrity)?;
                    let stored = f::read_keyring(&self.account, &self.locker_id, &ns, &bytes)
                        .map_err(format_error)?;
                    let stored_mac = f::nsk_mac(&self.account, &self.locker_id, &ns, &stored);
                    if self.created_here(&ns, &stored_mac)? {
                        stored_mac
                    } else {
                        // Only the creator publishes its generated key's authenticator.
                        // Wait for a concurrent creator's authenticated index entry.
                        for attempt in 0..16 {
                            let (fresh, _) = self.index().await?;
                            if let Some(entry) = fresh.namespaces.get(path) {
                                let (bytes, _) = self
                                    .backend
                                    .get(&key)
                                    .await
                                    .map_err(backend_error)?
                                    .ok_or_else(Error::integrity)?;
                                return self.finish_namespace(path, entry, &bytes).await;
                            }
                            backoff(attempt).await;
                        }
                        return Err(Error::new(
                            "integrity_error",
                            "Namespace creation is incomplete; restore its trusted index or retry on the creating device",
                        ));
                    }
                }
                Err(e) => return Err(backend_error(e)),
            };
            let catalogue = if index.catalogues {
                Some(
                    self.create_catalogue(&ns, NamespaceConfig::default(), BTreeMap::new())
                        .await?,
                )
            } else {
                None
            };
            let mut saved = false;
            for attempt in 0..16 {
                index
                    .namespaces
                    .entry(path.into())
                    .or_insert_with(|| Namespace {
                        ns_id: ns.to_vec(),
                        created_at: now(),
                        config: Default::default(),
                        nsk_mac: Some(mac),
                        catalogue: catalogue.clone(),
                    });
                match self.put_index(&mut index, tag.clone()).await {
                    Ok(_) => {
                        saved = true;
                        break;
                    }
                    Err(blob_backend::Error::PreconditionFailed) => {
                        backoff(attempt).await;
                        (index, tag) = self.index().await?;
                    }
                    Err(e) => return Err(backend_error(e)),
                }
            }
            if !saved {
                return Err(Error::conflict(0));
            }
            // A competing creator may have won the keyring's conditional write.
            keyring = self.backend.get(&key).await.map_err(backend_error)?;
        }
        let config = index.namespaces.get(path).ok_or_else(Error::integrity)?;
        if config.ns_id != ns {
            return Err(Error::integrity());
        }
        // The speculative read can precede a concurrent creator's keyring PUT
        // while the index read observes its later publication. Retry a miss
        // after observing the index, preserving the original read ordering.
        let (b, _) = match keyring {
            Some(value) => value,
            None => self
                .backend
                .get(&key)
                .await
                .map_err(backend_error)?
                .ok_or_else(Error::integrity)?,
        };
        self.finish_namespace(path, config, &b).await
    }
    fn namespace_keys(&self, path: &str, config: &Namespace, bytes: &[u8]) -> Result<NsKeys> {
        let ns = self.account.ns_id(path);
        if config.ns_id != ns {
            return Err(Error::integrity());
        }
        let nsk =
            f::read_keyring(&self.account, &self.locker_id, &ns, bytes).map_err(format_error)?;
        // Use only a namespace key authenticated by the account's index.
        let Some(expected) = config.nsk_mac else {
            return Err(Error::new(
                "integrity_error",
                "Namespace key needs migration; run blob doctor --migrate-namespace-keys against trusted storage",
            ));
        };
        let mac = f::nsk_mac(&self.account, &self.locker_id, &ns, &nsk);
        if !c::ct_eq(&expected, &mac) {
            return Err(Error::integrity());
        }
        self.pin(&ns, &mac)?;
        Ok(Self::keys_from_nsk(ns, &nsk, config))
    }
    fn keys_from_nsk(ns: [u8; 16], nsk: &[u8; 32], config: &Namespace) -> NsKeys {
        NsKeys {
            ns,
            names: c::derive(nsk.as_ref(), &ns, b"names"),
            head: c::derive(nsk.as_ref(), &ns, b"head"),
            wrap: c::derive(nsk.as_ref(), &ns, b"dek-wrap"),
            config: config.config.clone(),
            catalogue: config.catalogue.clone(),
            snapshot: None,
        }
    }
    /// Compare an authenticated namespace key with the one this device
    /// recorded first. Recording happens once per namespace and device.
    fn pin(&self, ns: &[u8; 16], mac: &[u8; 32]) -> Result<()> {
        if let Some(known) = self.pinned.lock().map_err(|_| Error::internal())?.get(ns) {
            return if c::ct_eq(known, mac) {
                Ok(())
            } else {
                Err(Error::integrity())
            };
        }
        let mut db = self.db.lock().map_err(|_| Error::internal())?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| Error::internal())?;
        let known: Option<Vec<u8>> = tx
            .query_row(
                "SELECT mac FROM ns_pins WHERE locker=? AND ns=?",
                params![self.locker_id, ns],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                _ => Err(Error::internal()),
            })?;
        match known {
            Some(known) if !c::ct_eq(&known, mac) => return Err(Error::integrity()),
            Some(_) => {}
            None => {
                tx.execute(
                    "INSERT INTO ns_pins(locker,ns,mac) VALUES (?,?,?)",
                    params![self.locker_id, ns, mac.as_slice()],
                )
                .map_err(|_| Error::internal())?;
            }
        }
        tx.commit().map_err(|_| Error::internal())?;
        drop(db);
        self.pinned
            .lock()
            .map_err(|_| Error::internal())?
            .insert(*ns, *mac);
        Ok(())
    }
    fn remember_initial_keys(&self, keys: &BTreeMap<[u8; 16], [u8; 32]>, pin: bool) -> Result<()> {
        let mut db = self.db.lock().map_err(|_| Error::internal())?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| Error::internal())?;
        for (ns, mac) in keys {
            let known = tx.query_row(
                "SELECT mac FROM ns_pins WHERE locker=? AND ns=?",
                params![self.locker_id, ns],
                |r| r.get::<_, Vec<u8>>(0),
            );
            match known {
                Ok(known) if !c::ct_eq(&known, mac) => return Err(Error::integrity()),
                Ok(_) | Err(rusqlite::Error::QueryReturnedNoRows) => {}
                Err(_) => return Err(Error::internal()),
            }
            tx.execute(
                if pin {
                    "INSERT OR IGNORE INTO ns_pins(locker,ns,mac) VALUES (?,?,?)"
                } else {
                    "INSERT OR IGNORE INTO ns_creations(locker,ns,mac) VALUES (?,?,?)"
                },
                params![self.locker_id, ns, mac],
            )
            .map_err(|_| Error::internal())?;
        }
        tx.commit().map_err(|_| Error::internal())?;
        drop(db);
        if pin {
            self.pinned
                .lock()
                .map_err(|_| Error::internal())?
                .extend(keys);
        }
        Ok(())
    }
    fn remember_creation(&self, ns: &[u8; 16], mac: &[u8; 32]) -> Result<()> {
        self.db
            .lock()
            .map_err(|_| Error::internal())?
            .execute(
                "INSERT OR IGNORE INTO ns_creations(locker,ns,mac) VALUES (?,?,?)",
                params![self.locker_id, ns, mac.as_slice()],
            )
            .map_err(|_| Error::internal())?;
        Ok(())
    }
    fn created_here(&self, ns: &[u8; 16], mac: &[u8; 32]) -> Result<bool> {
        self.db
            .lock()
            .map_err(|_| Error::internal())?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM ns_creations WHERE locker=? AND ns=? AND mac=?)",
                params![self.locker_id, ns, mac.as_slice()],
                |r| r.get(0),
            )
            .map_err(|_| Error::internal())
    }
    fn pinned_mac(&self, ns: &[u8; 16]) -> Result<Option<Vec<u8>>> {
        self.db
            .lock()
            .map_err(|_| Error::internal())?
            .query_row(
                "SELECT mac FROM ns_pins WHERE locker=? AND ns=?",
                params![self.locker_id, ns],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                _ => Err(Error::internal()),
            })
    }
    /// Namespaces whose keys the index does not authenticate. Operations on
    /// them fail closed until migration can validate their keys.
    pub async fn unauthenticated_namespaces(&self) -> Result<Vec<String>> {
        Ok(self
            .index()
            .await?
            .0
            .namespaces
            .into_iter()
            .filter(|(_, n)| n.nsk_mac.is_none())
            .map(|(path, _)| path)
            .collect())
    }
    /// Migrate legacy metadata. First-time migration requires an explicit
    /// assertion that the legacy store is trusted; local pins permit repairs.
    pub async fn migrate_namespace_keys(&self, trust_legacy: bool) -> Result<Vec<String>> {
        let (index, _) = self.index().await?;
        let mut macs = BTreeMap::new();
        for (path, entry) in index.namespaces.iter().filter(|(_, n)| n.nsk_mac.is_none()) {
            match self.validate_legacy_key(path, entry, trust_legacy).await {
                Ok(mac) => {
                    macs.insert(path.clone(), mac);
                }
                Err(e) if e.code == "integrity_error" || e.code == "rollback_detected" => {}
                Err(e) => return Err(e),
            }
        }
        if macs.is_empty() {
            return Ok(Vec::new());
        }
        for attempt in 0..16 {
            let (mut index, tag) = self.index().await?;
            let mut changed = false;
            for (path, mac) in &macs {
                if let Some(entry) = index.namespaces.get_mut(path)
                    && entry.nsk_mac.is_none()
                    && entry.ns_id == self.account.ns_id(path)
                {
                    entry.nsk_mac = Some(*mac);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
            match self.put_index(&mut index, tag).await {
                Ok(_) => break,
                Err(blob_backend::Error::PreconditionFailed) if attempt < 15 => {
                    backoff(attempt).await
                }
                Err(blob_backend::Error::PreconditionFailed) => return Err(Error::conflict(0)),
                Err(e) => return Err(backend_error(e)),
            }
        }
        Ok(macs.into_keys().collect())
    }
    async fn validate_legacy_key(
        &self,
        path: &str,
        entry: &Namespace,
        trust_legacy: bool,
    ) -> Result<[u8; 32]> {
        let ns = self.account.ns_id(path);
        if entry.ns_id != ns {
            return Err(Error::integrity());
        }
        let (bytes, _) = self
            .backend
            .get(&format!("ns/{}/keyring", c::b32(&ns)))
            .await
            .map_err(backend_error)?
            .ok_or_else(Error::integrity)?;
        let nsk =
            f::read_keyring(&self.account, &self.locker_id, &ns, &bytes).map_err(format_error)?;
        let mac = f::nsk_mac(&self.account, &self.locker_id, &ns, &nsk);
        // This device already authenticated a key for this namespace, for
        // example before an older binary rewrote the index without it.
        if let Some(known) = self.pinned_mac(&ns)? {
            return if c::ct_eq(&known, &mac) {
                Ok(mac)
            } else {
                Err(Error::integrity())
            };
        }
        if !trust_legacy {
            return Err(Error::integrity());
        }
        let keys = Self::keys_from_nsk(ns, &nsk, entry);
        let prefix = format!("ns/{}/h/", c::b32(&ns));
        let mut listed = BTreeSet::new();
        for item in blob_backend::all(self.backend.as_ref(), &prefix)
            .await
            .map_err(backend_error)?
        {
            let obj: [u8; 10] = c::unb32(
                item.key
                    .strip_prefix(&prefix)
                    .ok_or_else(Error::integrity)?,
            )
            .map_err(|_| Error::integrity())?
            .try_into()
            .map_err(|_| Error::integrity())?;
            // Decrypts and checks the head, and applies the rollback floor.
            self.head(&keys, &obj).await?.ok_or_else(Error::integrity)?;
            listed.insert(obj);
        }
        let observed: Vec<Vec<u8>> = {
            let db = self.db.lock().map_err(|_| Error::internal())?;
            let mut stmt = db
                .prepare("SELECT obj FROM seen WHERE locker=? AND ns=? AND version>0")
                .map_err(|_| Error::internal())?;
            stmt.query_map(params![self.locker_id, ns], |r| r.get(0))
                .map_err(|_| Error::internal())?
                .collect::<std::result::Result<_, _>>()
                .map_err(|_| Error::internal())?
        };
        if observed
            .iter()
            .any(|obj| obj.len() != 10 || !listed.iter().any(|l| l.as_slice() == obj.as_slice()))
        {
            return Err(Error::integrity());
        }
        self.pin(&ns, &mac)?;
        Ok(mac)
    }
    pub async fn configure(&self, path: &str, config: NamespaceConfig) -> Result<()> {
        if config.max_versions == 0
            || config.max_versions > 10000
            || config.max_object_size > f::MAX_SIZE
            || config.max_object_size == 0
        {
            return Err(Error::invalid("Invalid namespace limits"));
        }
        if config.append_only && config.default_ttl.is_some() {
            return Err(Error::invalid(
                "Append-only namespaces cannot expire content",
            ));
        }
        expires(config.default_ttl.as_deref())?;
        let keys = self.namespace(path, true).await?;
        if keys.catalogue.is_some() {
            return self.configure_catalogue(&keys, config).await;
        }
        for attempt in 0..16 {
            let (mut index, tag) = self.index().await?;
            index
                .namespaces
                .get_mut(path)
                .ok_or_else(Error::integrity)?
                .config = config.clone();
            match self.put_index(&mut index, tag).await {
                Ok(_) => return Ok(()),
                Err(blob_backend::Error::PreconditionFailed) => backoff(attempt).await,
                Err(e) => return Err(backend_error(e)),
            }
        }
        Err(Error::conflict(0))
    }
    fn object_id(keys: &NsKeys, reference: &ObjectRef) -> Result<[u8; 10]> {
        if let Some(name) = &reference.name {
            name_valid(name)?;
            Ok(c::id(&keys.names, b"obj\0", name))
        } else {
            reference
                .id
                .ok_or_else(|| Error::invalid("Give name or URI"))
        }
    }
    fn ids(&self, keys: &NsKeys, obj: &[u8; 10]) -> Vec<u8> {
        [
            self.locker_id.as_slice(),
            keys.ns.as_slice(),
            obj.as_slice(),
        ]
        .concat()
    }
    fn observed(&self, ns: &[u8; 16], obj: &[u8; 10], version: u64) -> Result<()> {
        let mut db = self.db.lock().map_err(|_| Error::internal())?;
        // Re-reading an unchanged head requires no write lock. An absent,
        // older or newer floor still takes the transactional path below.
        if db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM seen WHERE locker=? AND ns=? AND obj=? AND version=?)",
                params![self.locker_id, ns, obj, version as i64],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|_| Error::internal())?
        {
            return Ok(());
        }
        // Authentication uses a second connection to this SQLite file. Reserve
        // the write transaction before reading the floor so a concurrent token
        // update cannot invalidate a deferred read snapshot before its write.
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| Error::internal())?;
        let last: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM seen WHERE locker=? AND ns=? AND obj=?",
                params![self.locker_id, ns, obj],
                |r| r.get(0),
            )
            .map_err(|_| Error::internal())?;
        if version < (last as u64) {
            return Err(Error::new(
                "rollback_detected",
                "Backend head is older than a previously observed version",
            ));
        }
        tx.execute("INSERT INTO seen(locker,ns,obj,version) VALUES (?,?,?,?) ON CONFLICT(locker,ns,obj) DO UPDATE SET version=MAX(version,excluded.version)",params![self.locker_id,ns,obj,version as i64]).map_err(|_|Error::internal())?;
        tx.commit().map_err(|_| Error::internal())?;
        Ok(())
    }
    fn remember(&self, ns: &[u8; 16], obj: &[u8; 10], version: u64) -> Result<()> {
        self.db.lock().map_err(|_|Error::internal())?.execute("INSERT INTO seen(locker,ns,obj,version) VALUES (?,?,?,?) ON CONFLICT(locker,ns,obj) DO UPDATE SET version=MAX(version,excluded.version)",params![self.locker_id,ns,obj,version as i64]).map_err(|_|Error::internal())?;
        Ok(())
    }
    fn namespace_writer(&self, ns: &[u8; 16]) -> Result<Arc<tokio::sync::Mutex<()>>> {
        let mut locks = self
            .namespace_writes
            .lock()
            .map_err(|_| Error::internal())?;
        if let Some(lock) = locks.get(ns).and_then(Weak::upgrade) {
            return Ok(lock);
        }
        // Waiting callers own an Arc; prune only namespaces with no live writer.
        if locks.len() >= 256 {
            locks.retain(|_, lock| lock.strong_count() > 0);
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(*ns, Arc::downgrade(&lock));
        Ok(lock)
    }
    fn observation(&self, ns: &[u8; 16], obj: &[u8; 10]) -> Result<Arc<tokio::sync::Mutex<()>>> {
        let mut locks = self.observations.lock().map_err(|_| Error::internal())?;
        if let Some(lock) = locks.get(&(*ns, *obj)).and_then(Weak::upgrade) {
            return Ok(lock);
        }
        // Waiters retain an Arc, so removing idle entries cannot split a live
        // object's ordering. Reclaim idle entries without retaining every ID.
        if locks.len() >= 256 {
            locks.retain(|_, lock| lock.strong_count() > 0);
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert((*ns, *obj), Arc::downgrade(&lock));
        Ok(lock)
    }
    async fn head(&self, keys: &NsKeys, obj: &[u8; 10]) -> Result<Option<(Head, ETag)>> {
        if keys.catalogue.is_some() {
            return self.catalogue_head(keys, obj).await;
        }
        let _observation = self.observation(&keys.ns, obj)?.lock_owned().await;
        self.read_head(keys, obj).await
    }
    // Caller holds this object's observation lock across the network read and
    // version-floor update. Otherwise a delayed response can look like rollback.
    async fn read_head(&self, keys: &NsKeys, obj: &[u8; 10]) -> Result<Option<(Head, ETag)>> {
        let key = format!("ns/{}/h/{}", c::b32(&keys.ns), c::b32(obj));
        let Some((b, t)) = self.backend.get(&key).await.map_err(backend_error)? else {
            self.observed(&keys.ns, obj, 0)?;
            return Ok(None);
        };
        let cached = self
            .heads
            .lock()
            .map_err(|_| Error::internal())?
            .get(&key)
            .filter(|(tag, _)| tag == &t)
            .map(|(_, h)| h.clone());
        let head: Head = if let Some(h) = cached {
            h
        } else {
            f::read_record(2, &self.ids(keys, obj), &keys.head, &b).map_err(format_error)?
        };
        if head.current.version == 0
            || head
                .versions
                .first()
                .is_none_or(|v| v.version != head.current.version)
            || head
                .versions
                .windows(2)
                .any(|w| w[0].version <= w[1].version)
        {
            return Err(Error::integrity());
        }
        self.observed(&keys.ns, obj, head.current.version)?;
        self.heads
            .lock()
            .map_err(|_| Error::internal())?
            .insert(key, (t.clone(), head.clone()));
        Ok(Some((head, t)))
    }
    pub async fn put(
        &self,
        ns: &str,
        name: &str,
        pt: &[u8],
        options: PutOptions,
        writer: &str,
    ) -> Result<Object> {
        self.write(ns, name, pt, options, writer, WriteKind::Put)
            .await
    }
    async fn write(
        &self,
        ns: &str,
        name: &str,
        pt: &[u8],
        options: PutOptions,
        writer: &str,
        kind: WriteKind,
    ) -> Result<Object> {
        let deleted = matches!(kind, WriteKind::Delete);
        name_valid(name)?;
        if options.tags.len() > 32
            || options
                .tags
                .iter()
                .any(|t| t.is_empty() || t.chars().count() > 64 || t.chars().any(char::is_control))
            || serde_json::to_vec(&options.meta)
                .map_err(|_| Error::internal())?
                .len()
                > 4096
        {
            return Err(Error::invalid("Tags or metadata exceed limits"));
        }
        if options.content_type.as_ref().is_some_and(|t| {
            t.is_empty() || t.len() > MAX_CONTENT_TYPE || t.chars().any(char::is_control)
        }) {
            return Err(Error::invalid(
                "Content type must be 1–255 bytes without control characters",
            ));
        }
        namespace_valid(ns)?;
        // Queue local writers before reading the catalogue snapshot. Other
        // engines, policy changes and GC still contend through the backend CAS.
        let _writer = if self.catalogue_format() {
            Some(
                self.namespace_writer(&self.account.ns_id(ns))?
                    .lock_owned()
                    .await,
            )
        } else {
            None
        };
        let keys = self.namespace(ns, true).await?;
        if keys.catalogue.is_some() {
            return self
                .write_catalogue(ns, name, pt, options, writer, kind, &keys)
                .await;
        }
        if pt.len() > keys.config.max_object_size {
            return Err(Error::new(
                "too_large",
                "Object exceeds namespace size limit",
            ));
        }
        let obj = c::id::<10>(&keys.names, b"obj\0", name);
        let base = format!("ns/{}", c::b32(&keys.ns));
        let hk = format!("{base}/h/{}", c::b32(&obj));
        if keys.config.append_only && (deleted || options.ttl.is_some()) {
            return Err(Error::new(
                "forbidden",
                "Append-only content cannot be deleted or expire",
            ));
        }
        let expiry = if keys.config.append_only || deleted {
            None
        } else {
            expires(
                options
                    .ttl
                    .as_deref()
                    .or(keys.config.default_ttl.as_deref()),
            )?
        };
        for attempt in 0..6 {
            let previous = self.head(&keys, &obj).await?;
            let current = previous.as_ref().map_or(0, |(h, _)| h.current.version);
            if options.if_version.is_some_and(|v| v != current) {
                return Err(Error::conflict(current));
            }
            if keys.config.append_only
                && previous
                    .as_ref()
                    .is_some_and(|(head, _)| head.versions.len() >= keys.config.max_versions)
            {
                return Err(Error::new(
                    "retention_limit",
                    "Append-only history limit reached; increase max_versions or use a new object",
                ));
            }
            let ver = current
                .checked_add(1)
                .filter(|v| *v <= i64::MAX as u64)
                .ok_or_else(|| Error::invalid("Version exhausted"))?;
            let content_type = options.content_type.clone().unwrap_or_else(|| {
                if name.ends_with(".md") {
                    "text/markdown"
                } else if std::str::from_utf8(pt).is_ok() {
                    "text/plain"
                } else {
                    "application/octet-stream"
                }
                .into()
            });
            let meta = Meta {
                name: name.into(),
                content_type,
                plaintext_len: pt.len() as u64,
                sha256: c::hash(pt),
                created_at: now(),
                written_by: writer.into(),
                tags: options.tags.clone(),
                meta: options.meta.clone(),
                approx_tokens: std::str::from_utf8(pt)
                    .ok()
                    .map(|_| (pt.len() as u64).div_ceil(4)),
                expires_at: expiry.clone(),
                deleted,
            };
            let file = format!(
                "{base}/o/{}/{ver:020}-{}",
                c::b32(&obj),
                hex::encode(c::random::<4>(&mut OsEntropy).map_err(crypto_error)?)
            );
            let loc = Location {
                locker: self.locker_id,
                ns: keys.ns,
                obj,
                version: ver,
            };
            let ct =
                f::version(loc, &keys.wrap, &meta, pt, &mut OsEntropy).map_err(format_error)?;
            self.backend
                .put(&file, ct.into(), PutMode::IfAbsent)
                .await
                .map_err(backend_error)?;
            let entry = Entry {
                version: ver,
                file,
                meta,
            };
            let mut versions = previous
                .as_ref()
                .map_or_else(Vec::new, |(h, _)| h.versions.clone());
            versions.insert(0, entry.clone());
            if !keys.config.append_only {
                versions.truncate(keys.config.max_versions);
            }
            let head = Head {
                current: entry.clone(),
                versions,
            };
            let ct = f::record(2, &self.ids(&keys, &obj), &keys.head, &head, &mut OsEntropy)
                .map_err(format_error)?;
            let mode = previous.map_or(PutMode::IfAbsent, |(_, t)| PutMode::IfMatch(t));
            match self.backend.put(&hk, ct.into(), mode).await {
                Ok(_) => {
                    let _observation = self.observation(&keys.ns, &obj)?.lock_owned().await;
                    self.remember(&keys.ns, &obj, ver)?;
                    return Ok(Object {
                        uri: format!("blob://{ns}/blb_{}", c::b32(&obj)),
                        entry,
                        content: Vec::new(),
                    });
                }
                Err(blob_backend::Error::PreconditionFailed) => {
                    if options.if_version.is_some() {
                        let latest = self
                            .head(&keys, &obj)
                            .await?
                            .map_or(0, |(h, _)| h.current.version);
                        return Err(Error::conflict(latest));
                    }
                    backoff(attempt).await;
                }
                Err(e) => return Err(backend_error(e)),
            }
        }
        Err(Error::conflict(0))
    }
    pub async fn stat(&self, r: &ObjectRef, include_deleted: bool) -> Result<(String, Head)> {
        let keys = self.namespace(&r.namespace, false).await?;
        self.stat_with_keys(r, &keys, include_deleted).await
    }
    /// Inspect authorized references in input order using one fresh namespace
    /// index and one authenticated keyring per namespace for this batch only.
    /// Per-reference errors let callers retain missing artifacts in their output.
    /// Authorization remains the caller's responsibility.
    pub async fn stat_many(
        &self,
        refs: &[ObjectRef],
        include_deleted: bool,
    ) -> Result<Vec<StatResult>> {
        if refs.is_empty() {
            return Ok(Vec::new());
        }
        // Preserve overlapping index/keyring reads for the common single-item
        // case; grouping would add a sequential metadata round trip here.
        if refs.len() == 1 {
            return Ok(vec![self.stat(&refs[0], include_deleted).await]);
        }
        let mut names = BTreeSet::new();
        for r in refs {
            namespace_valid(&r.namespace)?;
            names.insert(r.namespace.clone());
        }
        let (index, _) = self.index().await?;
        let namespaces = stream::iter(names)
            .map(|name| {
                let index = &index;
                async move {
                    let keys = async {
                        let config = index
                            .namespaces
                            .get(&name)
                            .ok_or_else(|| Error::new("not_found", "Namespace not found"))?;
                        let ns = self.account.ns_id(&name);
                        if config.ns_id != ns {
                            return Err(Error::integrity());
                        }
                        let key = format!("ns/{}/keyring", c::b32(&ns));
                        let (bytes, _) = self
                            .backend
                            .get(&key)
                            .await
                            .map_err(backend_error)?
                            .ok_or_else(Error::integrity)?;
                        self.finish_namespace(&name, config, &bytes).await
                    }
                    .await;
                    (name, keys)
                }
            })
            .buffered(8)
            .collect::<BTreeMap<_, _>>()
            .await;
        Ok(stream::iter(refs.to_vec())
            .map(|r| {
                let namespaces = &namespaces;
                async move {
                    match namespaces
                        .get(r.namespace.as_str())
                        .ok_or_else(Error::internal)?
                    {
                        Ok(keys) => self.stat_with_keys(&r, keys, include_deleted).await,
                        Err(error) => Err(error.clone()),
                    }
                }
            })
            .buffered(8)
            .collect()
            .await)
    }
    async fn stat_with_keys(
        &self,
        r: &ObjectRef,
        keys: &NsKeys,
        include_deleted: bool,
    ) -> StatResult {
        let obj = Self::object_id(keys, r)?;
        let (h, _) = self
            .head(keys, &obj)
            .await?
            .ok_or_else(|| Error::new("not_found", "Object not found"))?;
        if !include_deleted
            && (h.current.meta.deleted || !keys.config.append_only && expired(&h.current.meta))
        {
            return Err(Error::new("not_found", "Object is deleted or expired"));
        }
        if r.version
            .is_some_and(|version| !h.versions.iter().any(|e| e.version == version))
        {
            return Err(Error::new("not_found", "Version no longer retained"));
        }
        Ok((format!("blob://{}/blb_{}", r.namespace, c::b32(&obj)), h))
    }
    pub async fn get(
        &self,
        r: &ObjectRef,
        include_deleted: bool,
        range: Option<std::ops::Range<u64>>,
    ) -> Result<Object> {
        Ok(self.get_with_head(r, include_deleted, range).await?.0)
    }
    /// Return content and the same authenticated head used to select its version.
    pub async fn get_with_head(
        &self,
        r: &ObjectRef,
        include_deleted: bool,
        range: Option<std::ops::Range<u64>>,
    ) -> Result<(Object, Head)> {
        let keys = self.namespace(&r.namespace, false).await?;
        let obj = Self::object_id(&keys, r)?;
        let (h, _) = self
            .head(&keys, &obj)
            .await?
            .ok_or_else(|| Error::new("not_found", "Object not found"))?;
        if !include_deleted
            && (h.current.meta.deleted || !keys.config.append_only && expired(&h.current.meta))
        {
            return Err(Error::new("not_found", "Object is deleted or expired"));
        }
        let entry = if let Some(v) = r.version {
            h.versions
                .iter()
                .find(|e| e.version == v)
                .ok_or_else(|| Error::new("not_found", "Version no longer retained"))?
        } else {
            &h.current
        };
        let expected = format!(
            "ns/{}/o/{}/{:020}-",
            c::b32(&keys.ns),
            c::b32(&obj),
            entry.version
        );
        if !entry.file.starts_with(&expected)
            || !(entry.file.len() == expected.len() + 8
                || keys.catalogue.is_some() && entry.file.len() == expected.len() + 32)
            || !entry.file[expected.len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::integrity());
        }
        let loc = Location {
            locker: self.locker_id,
            ns: keys.ns,
            obj,
            version: entry.version,
        };
        let content = if let Some(range) = range {
            if range.start > range.end || range.end > entry.meta.plaintext_len {
                return Err(Error::invalid("Byte range is outside the object"));
            }
            let fixed = self
                .backend
                .get_range(&entry.file, 0..f::FIXED_HEADER as u64)
                .await
                .map_err(backend_error)?;
            let hl = f::header_len(&fixed).map_err(format_error)?;
            let header = self
                .backend
                .get_range(&entry.file, 0..hl as u64)
                .await
                .map_err(backend_error)?;
            let reader = f::VersionReader::new(loc, &keys.wrap, &header).map_err(format_error)?;
            if reader.meta != entry.meta {
                return Err(Error::integrity());
            }
            if self
                .backend
                .size(&entry.file)
                .await
                .map_err(backend_error)?
                != reader.total_len as u64
            {
                return Err(Error::integrity());
            }
            let mut out = Vec::new();
            if range.start < range.end {
                let first = range.start as usize / f::CHUNK;
                let last = (range.end as usize - 1) / f::CHUNK;
                for i in first..=last {
                    let ct = self
                        .backend
                        .get_range(&entry.file, reader.chunk_range(i).map_err(format_error)?)
                        .await
                        .map_err(backend_error)?;
                    out.extend(reader.chunk(i, &ct).map_err(format_error)?);
                }
                let offset = range.start as usize % f::CHUNK;
                out = out[offset..offset + (range.end - range.start) as usize].to_vec();
            } else {
                let ct = self
                    .backend
                    .get_range(
                        &entry.file,
                        reader
                            .chunk_range(reader.chunk_count - 1)
                            .map_err(format_error)?,
                    )
                    .await
                    .map_err(backend_error)?;
                reader
                    .chunk(reader.chunk_count - 1, &ct)
                    .map_err(format_error)?;
            }
            out
        } else {
            let (b, _) = self
                .backend
                .get(&entry.file)
                .await
                .map_err(backend_error)?
                .ok_or_else(Error::integrity)?;
            let reader = f::VersionReader::new(loc, &keys.wrap, &b).map_err(format_error)?;
            if reader.meta != entry.meta {
                return Err(Error::integrity());
            }
            reader.all(&b).map_err(format_error)?
        };
        Ok((
            Object {
                uri: format!(
                    "blob://{}/blb_{}@{}",
                    r.namespace,
                    c::b32(&obj),
                    entry.version
                ),
                entry: entry.clone(),
                content,
            },
            h,
        ))
    }
    pub async fn list(&self, ns: &str, include_deleted: bool) -> Result<Vec<(String, Head)>> {
        let keys = self.namespace(ns, false).await?;
        if keys.catalogue.is_some() {
            return self.list_catalogue(ns, &keys, include_deleted).await;
        }
        let prefix = format!("ns/{}/h/", c::b32(&keys.ns));
        let entries = blob_backend::all(self.backend.as_ref(), &prefix)
            .await
            .map_err(backend_error)?;
        let mut out = stream::iter(entries)
            .map(|entry| {
                let keys = &keys;
                let prefix = &prefix;
                async move {
                    let raw = c::unb32(
                        entry
                            .key
                            .strip_prefix(prefix)
                            .ok_or_else(Error::integrity)?,
                    )
                    .map_err(|_| Error::integrity())?;
                    let obj = raw.try_into().map_err(|_| Error::integrity())?;
                    let _observation = self.observation(&keys.ns, &obj)?.lock_owned().await;
                    let cached = self
                        .heads
                        .lock()
                        .map_err(|_| Error::internal())?
                        .get(&entry.key)
                        .filter(|(tag, _)| tag == &entry.etag)
                        .cloned();
                    let current = if let Some((tag, head)) = cached {
                        match self.observed(&keys.ns, &obj, head.current.version) {
                            Ok(()) => Some((head, tag)),
                            Err(e) if e.code == "rollback_detected" => {
                                self.read_head(keys, &obj).await?
                            }
                            Err(e) => return Err(e),
                        }
                    } else {
                        self.read_head(keys, &obj).await?
                    };
                    if let Some((h, _)) = current
                        && (include_deleted
                            || !h.current.meta.deleted
                                && (keys.config.append_only || !expired(&h.current.meta)))
                    {
                        Ok(Some((format!("blob://{ns}/blb_{}", c::b32(&obj)), h)))
                    } else {
                        Ok(None)
                    }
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
    pub async fn delete(&self, r: &ObjectRef, writer: &str) -> Result<Object> {
        let keys = self.namespace(&r.namespace, false).await?;
        if keys.config.append_only {
            return Err(Error::new("forbidden", "Namespace is append-only"));
        }
        let (_, h) = self.stat(r, true).await?;
        self.write(
            &r.namespace,
            &h.current.meta.name,
            b"",
            PutOptions {
                if_version: Some(h.current.version),
                ..Default::default()
            },
            writer,
            WriteKind::Delete,
        )
        .await
    }
    pub async fn restore(&self, r: &ObjectRef, version: u64, writer: &str) -> Result<Object> {
        let keys = self.namespace(&r.namespace, false).await?;
        if keys.config.append_only {
            return Err(Error::new("forbidden", "Namespace is append-only"));
        }
        let (_, h) = self.stat(r, true).await?;
        let mut old = r.clone();
        old.version = Some(version);
        let old = self.get(&old, true, None).await?;
        if old.entry.meta.deleted {
            return Err(Error::invalid("Cannot restore a tombstone"));
        }
        let m = old.entry.meta;
        self.write(
            &r.namespace,
            &m.name,
            &old.content,
            PutOptions {
                content_type: Some(m.content_type),
                tags: m.tags,
                meta: m.meta,
                ttl: m.expires_at,
                if_version: Some(h.current.version),
            },
            writer,
            WriteKind::Restore,
        )
        .await
    }
    pub async fn accept_rollback(&self, r: &ObjectRef) -> Result<()> {
        namespace_valid(&r.namespace)?;
        // An explicit object URI identifies the local floor even while a legacy
        // namespace awaits migration. This does not authorize its key or data.
        let (ns, obj) = if let Some(obj) = r.id.filter(|_| r.name.is_none()) {
            (self.account.ns_id(&r.namespace), obj)
        } else {
            let keys = self.namespace(&r.namespace, false).await?;
            (keys.ns, Self::object_id(&keys, r)?)
        };
        let _observation = self.observation(&ns, &obj)?.lock_owned().await;
        self.db
            .lock()
            .map_err(|_| Error::internal())?
            .execute(
                "DELETE FROM seen WHERE locker=? AND ns=? AND obj=?",
                params![self.locker_id, ns, obj],
            )
            .map_err(|_| Error::internal())?;
        self.heads
            .lock()
            .map_err(|_| Error::internal())?
            .remove(&format!("ns/{}/h/{}", c::b32(&ns), c::b32(&obj)));
        Ok(())
    }
    pub async fn gc(&self) -> Result<serde_json::Value> {
        if self.index().await?.0.catalogues {
            return self.gc_catalogues().await;
        }
        let mut tombstones = 0;
        let mut pruned = 0;
        for (ns, entry) in &self.namespaces().await? {
            // Preserve pending namespaces until their owner completes migration.
            if entry.nsk_mac.is_none() {
                continue;
            }
            for (uri, h) in self.list(ns, true).await? {
                // Refresh policy per object; namespace configuration may have changed
                // since the initial listing. Orphan cleanup below still applies.
                let keys = self.namespace(ns, false).await?;
                if keys.config.append_only {
                    continue;
                }
                if !h.current.meta.deleted && expired(&h.current.meta) {
                    let result = self
                        .write(
                            ns,
                            &h.current.meta.name,
                            b"",
                            PutOptions {
                                if_version: Some(h.current.version),
                                ..Default::default()
                            },
                            "gc",
                            WriteKind::Delete,
                        )
                        .await;
                    if result.is_ok() {
                        tombstones += 1;
                    } else if result
                        .as_ref()
                        .err()
                        .is_some_and(|e| e.code != "conflict" && e.code != "forbidden")
                    {
                        return Err(result.err().unwrap_or_else(Error::internal));
                    }
                }
                let r = ObjectRef::uri(&uri)?;
                let keys = self.namespace(ns, false).await?;
                if keys.config.append_only {
                    continue;
                }
                let obj = Self::object_id(&keys, &r)?;
                let prefix = format!("ns/{}/o/{}/", c::b32(&keys.ns), c::b32(&obj));
                let files = blob_backend::all(self.backend.as_ref(), &prefix)
                    .await
                    .map_err(backend_error)?;
                let Some((mut fresh, etag)) = self.head(&keys, &obj).await? else {
                    continue;
                };
                let old_tombstone = fresh.current.meta.deleted
                    && OffsetDateTime::parse(&fresh.current.meta.created_at, &Rfc3339)
                        .is_ok_and(|t| (OffsetDateTime::now_utc() - t).whole_days() >= 30);
                let retained = if old_tombstone {
                    1
                } else {
                    keys.config.max_versions
                };
                if fresh.versions.len() > retained {
                    fresh.versions.truncate(retained);
                    let ct = f::record(
                        2,
                        &self.ids(&keys, &obj),
                        &keys.head,
                        &fresh,
                        &mut OsEntropy,
                    )
                    .map_err(format_error)?;
                    let key = format!("ns/{}/h/{}", c::b32(&keys.ns), c::b32(&obj));
                    match self
                        .backend
                        .put(&key, ct.into(), PutMode::IfMatch(etag))
                        .await
                    {
                        Ok(_) => {}
                        Err(blob_backend::Error::PreconditionFailed) => continue,
                        Err(e) => return Err(backend_error(e)),
                    }
                }
                for file in files {
                    let referenced = fresh.versions.iter().any(|v| v.file == file.key);
                    if file.key != fresh.current.file
                        && (!referenced || old_tombstone)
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
            }
            // Also collect aborted first writes whose object never acquired a head.
            let keys = self.namespace(ns, false).await?;
            let prefix = format!("ns/{}/o/", c::b32(&keys.ns));
            for file in blob_backend::all(self.backend.as_ref(), &prefix)
                .await
                .map_err(backend_error)?
            {
                if OffsetDateTime::now_utc().unix_timestamp().max(0) as u64
                    <= file.modified.saturating_add(3600)
                {
                    continue;
                }
                let rest = file
                    .key
                    .strip_prefix(&prefix)
                    .ok_or_else(Error::integrity)?;
                let Some((id, _)) = rest.split_once('/') else {
                    continue;
                };
                let obj: [u8; 10] = c::unb32(id)
                    .map_err(|_| Error::integrity())?
                    .try_into()
                    .map_err(|_| Error::integrity())?;
                let current = self.head(&keys, &obj).await?;
                if current
                    .as_ref()
                    .is_none_or(|(h, _)| !h.versions.iter().any(|v| v.file == file.key))
                {
                    self.backend
                        .delete(&file.key)
                        .await
                        .map_err(backend_error)?;
                    pruned += 1;
                }
            }
        }
        Ok(serde_json::json!({"tombstoned":tombstones,"pruned":pruned}))
    }
}
async fn backoff(attempt: u32) {
    let jitter = c::random::<1>(&mut OsEntropy).map_or(5, |b| u64::from(b[0]) % 10);
    tokio::time::sleep(std::time::Duration::from_millis(
        (1u64 << attempt.min(7)) + jitter,
    ))
    .await;
}
#[cfg(test)]
mod time_tests {
    use super::*;
    #[test]
    fn ttl_units_and_utc_serialization_are_compatible() {
        for (text, seconds) in [
            ("7d", 604800),
            ("90 days", 7776000),
            ("1h 12min 5s", 4325),
            ("1month", 2630016),
            ("1y", 31557600),
            ("2wk", 1209600),
            ("0s", 0),
        ] {
            assert_eq!(
                ttl_duration(text).unwrap().whole_seconds(),
                seconds,
                "{text}"
            );
        }
        assert_eq!(ttl_duration("1.5s").unwrap().whole_milliseconds(), 1500);
        assert_eq!(ttl_duration("1ms").unwrap().whole_nanoseconds(), 1_000_000);
        assert_eq!(
            expires(Some("2026-12-16T12:34:56.789123-08:00"))
                .unwrap()
                .unwrap(),
            "2026-12-16T20:34:56.789Z"
        );
        for invalid in [
            "",
            "7",
            "-1d",
            "inf",
            "1e99d",
            "99999999999999999999y",
            "tomorrow",
        ] {
            assert!(expires(Some(invalid)).is_err(), "{invalid}");
        }
    }
}
