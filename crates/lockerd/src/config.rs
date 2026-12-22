use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use blob_crypto::{self as c, OsEntropy, Secret};
use blob_ipc::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub locker_id: String,
    pub backend: BackendConfig,
    pub secret_mode: String,
    #[serde(default)]
    pub mcp: McpConfig,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct McpConfig {
    pub allowed_roots: Vec<PathBuf>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct BackendConfig {
    pub kind: String,
    pub path: Option<PathBuf>,
    pub bucket: Option<String>,
    #[serde(default)]
    pub prefix: String,
    pub endpoint: Option<String>,
    pub region: Option<String>,
}
impl BackendConfig {
    pub fn local(path: PathBuf) -> Self {
        Self {
            kind: "local".into(),
            path: Some(path),
            bucket: None,
            prefix: String::new(),
            endpoint: None,
            region: None,
        }
    }
    pub fn open(&self) -> Result<Arc<dyn blob_backend::Backend>> {
        match self.kind.as_str() {
            "local" => Ok(Arc::new(
                blob_backend::Local::new(
                    self.path
                        .as_ref()
                        .ok_or_else(|| Error::invalid("Local backend requires a path"))?,
                )
                .map_err(blob_core::backend_error)?,
            )),
            "s3" => Ok(Arc::new(
                blob_backend::S3::new(
                    self.bucket
                        .as_deref()
                        .ok_or_else(|| Error::invalid("S3 requires --bucket"))?,
                    &self.prefix,
                    self.endpoint.as_deref(),
                    self.region.as_deref(),
                )
                .map_err(blob_core::backend_error)?,
            )),
            _ => Err(Error::invalid("Backend must be local or s3")),
        }
    }
}
impl Config {
    pub fn load() -> Result<Self> {
        let b = std::fs::read_to_string(blob_client::home()?.join("config.toml"))
            .map_err(|_| Error::new("not_found", "Locker not initialized; run blob init"))?;
        toml::from_str(&b).map_err(|_| Error::invalid("Invalid config.toml"))
    }
    pub fn save(&self) -> Result<()> {
        private_write(
            &blob_client::home()?.join("config.toml"),
            toml::to_string_pretty(self)
                .map_err(|_| Error::internal())?
                .as_bytes(),
        )
    }
}
/// Atomically create or replace `path` with a private file.
pub fn private_write(path: &Path, bytes: &[u8]) -> Result<()> {
    write_file(path, bytes, true)
}
/// Like `private_write`, but never replaces an existing file.
pub fn private_write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    write_file(path, bytes, false)
}
fn write_file(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::invalid("Path must name a file"))?;
    // A bare file name has an empty parent: the current directory.
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    // Files may go into an existing shared parent (even the home directory).
    // Only restrict directories created here, never one that already exists.
    if !parent.exists() {
        blob_backend::private_dir(parent).map_err(|_| Error::internal())?;
    }
    #[cfg(windows)]
    let _pins = blob_fs::windows::pin(parent, false).map_err(|_| Error::internal())?;
    let mut f = tempfile::NamedTempFile::new_in(parent).map_err(|_| Error::internal())?;
    blob_backend::private_file(f.path()).map_err(|_| Error::internal())?;
    f.write_all(bytes).map_err(|_| Error::internal())?;
    f.as_file().sync_all().map_err(|_| Error::internal())?;
    let saved = if replace {
        f.persist(path)
    } else {
        f.persist_noclobber(path)
    };
    saved.map_err(|e| {
        if !replace && e.error.kind() == std::io::ErrorKind::AlreadyExists {
            Error::invalid("Output file already exists")
        } else {
            Error::internal()
        }
    })?;
    blob_fs::sync_directory(parent).map_err(|_| Error::internal())
}
pub fn env_master() -> Result<Option<Secret>> {
    std::env::var("BLOB_MASTER_SECRET")
        .ok()
        .map(|s| {
            let bytes = zeroize::Zeroizing::new(
                B64.decode(s)
                    .map_err(|_| Error::invalid("BLOB_MASTER_SECRET must be base64"))?,
            );
            Ok(Secret::new(bytes.as_slice().try_into().map_err(|_| {
                Error::invalid("Master secret must be 32 bytes")
            })?))
        })
        .transpose()
}
fn passphrase(confirm: bool) -> Result<zeroize::Zeroizing<String>> {
    if let Ok(p) = std::env::var("BLOB_PASSPHRASE") {
        if p.is_empty() {
            return Err(Error::invalid("Passphrase cannot be empty"));
        }
        return Ok(zeroize::Zeroizing::new(p));
    }
    let p=zeroize::Zeroizing::new(rpassword::prompt_password("Locker passphrase: ").map_err(|_|Error::invalid("No keyring available. Run interactively to enter a passphrase, or use --insecure-file-key for tests."))?);
    if p.is_empty() {
        return Err(Error::invalid("Passphrase cannot be empty"));
    }
    if confirm {
        let again = zeroize::Zeroizing::new(
            rpassword::prompt_password("Confirm passphrase: ").map_err(|_| Error::internal())?,
        );
        if *again != *p {
            return Err(Error::invalid("Passphrases differ"));
        }
    }
    Ok(p)
}
pub fn save_master(cfg: &mut Config, master: &[u8; 32], insecure: bool) -> Result<()> {
    if let Some(env) = env_master()? {
        if *env != *master {
            return Err(Error::invalid(
                "BLOB_MASTER_SECRET does not match the recovery phrase",
            ));
        }
        cfg.secret_mode = "env".into();
        return Ok(());
    }
    if insecure {
        eprintln!(
            "WARNING: --insecure-file-key stores the master secret in plaintext. Use only for tests."
        );
        let mut b = zeroize::Zeroizing::new(b"PLAIN1".to_vec());
        b.extend(master);
        private_write(&blob_client::home()?.join("secret.key"), &b)?;
        cfg.secret_mode = "insecure".into();
        return Ok(());
    }
    if !(cfg!(windows) && std::env::var_os("BLOB_PASSPHRASE").is_some())
        && let Ok(entry) = blob_client::credential_entry(&cfg.locker_id)
    {
        let encoded = zeroize::Zeroizing::new(B64.encode(master));
        if entry.set_password(&encoded).is_ok() {
            cfg.secret_mode = "keyring".into();
            return Ok(());
        }
    }
    let pass = passphrase(true)?;
    let salt = c::random::<16>(&mut OsEntropy).map_err(|_| Error::internal())?;
    let nonce = c::random::<24>(&mut OsEntropy).map_err(|_| Error::internal())?;
    let key = c::passphrase_key(&pass, &salt).map_err(|_| Error::internal())?;
    let mut b = b"BKEY1".to_vec();
    b.extend(salt);
    b.extend(nonce);
    b.extend(
        c::seal(&key, &nonce, master, cfg.locker_id.as_bytes()).map_err(|_| Error::internal())?,
    );
    private_write(&blob_client::home()?.join("secret.key"), &b)?;
    cfg.secret_mode = "passphrase".into();
    Ok(())
}
pub fn load_master(cfg: &Config) -> Result<Secret> {
    if let Some(s) = env_master()? {
        return Ok(s);
    }
    if cfg.secret_mode == "keyring" {
        let entry = blob_client::credential_entry(&cfg.locker_id)
            .map_err(|_| Error::new("forbidden", "Keyring unavailable"))?;
        let p = zeroize::Zeroizing::new(
            entry
                .get_password()
                .map_err(|_| Error::new("forbidden", "Keyring is locked or unavailable"))?,
        );
        let b = zeroize::Zeroizing::new(B64.decode(p.as_bytes()).map_err(|_| Error::integrity())?);
        return Ok(Secret::new(
            b.as_slice().try_into().map_err(|_| Error::integrity())?,
        ));
    }
    let b = zeroize::Zeroizing::new(
        std::fs::read(blob_client::home()?.join("secret.key"))
            .map_err(|_| Error::new("forbidden", "Master key unavailable"))?,
    );
    if cfg.secret_mode == "insecure" && b.starts_with(b"PLAIN1") && b.len() == 38 {
        return Ok(Secret::new(
            b[6..].try_into().map_err(|_| Error::integrity())?,
        ));
    }
    if b.len() != 93 || !b.starts_with(b"BKEY1") {
        return Err(Error::integrity());
    }
    let pass = passphrase(false)?;
    let key = c::passphrase_key(&pass, &b[5..21]).map_err(|_| Error::internal())?;
    let pt = c::open(
        &key,
        b[21..45].try_into().map_err(|_| Error::integrity())?,
        &b[45..],
        cfg.locker_id.as_bytes(),
    )
    .map_err(|_| Error::new("forbidden", "Incorrect passphrase"))?;
    Ok(Secret::new(
        pt.as_slice().try_into().map_err(|_| Error::integrity())?,
    ))
}

pub fn sync_home() -> Result<()> {
    blob_fs::sync_directory(&blob_client::home()?).map_err(|_| Error::internal())
}

/// Keep keyring-backed lockers' admin credentials out of ordinary files.
/// Existing file-backed lockers retain their storage mode.
pub fn save_admin(cfg: &Config, token: &str) -> Result<()> {
    let home = blob_client::home()?;
    if cfg.secret_mode != "keyring" {
        return private_write(&home.join("admin.token"), token.as_bytes());
    }
    let pointer = home.join("admin.keyring");
    let account = match std::fs::read_to_string(&pointer) {
        Ok(value) => value,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => format!(
            "admin:{}",
            hex::encode(c::random::<16>(&mut OsEntropy).map_err(|_| Error::internal())?)
        ),
        Err(_) => {
            return Err(Error::new(
                "forbidden",
                "Cannot read admin credential location",
            ));
        }
    };
    blob_client::credential_entry(&account)
        .and_then(|entry| entry.set_password(token))
        .map_err(|_| Error::new("forbidden", "Cannot save admin credential in keyring"))?;
    // A publication error may occur after rename (for example directory sync).
    // Rotation must retain both credentials until the saved one is reconciled.
    if !pointer.exists() {
        private_write(&pointer, account.as_bytes())?;
    }
    cleanup_legacy_admin();
    Ok(())
}

pub fn cleanup_legacy_admin() {
    let cleanup = || -> Result<()> {
        match std::fs::remove_file(blob_client::home()?.join("admin.token")) {
            Ok(()) => sync_home(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::internal()),
        }
    };
    if cleanup().is_err() {
        eprintln!(
            "Legacy admin.token cleanup is incomplete; retry daemon startup after fixing file permissions."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn writes_restrict_only_directories_they_create() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let temp = tempfile::tempdir().unwrap();
        let shared = temp.path().join("home");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
        private_write(&shared.join("client.json"), b"{}").unwrap();
        assert_eq!(mode(&shared), 0o755);
        assert_eq!(mode(&shared.join("client.json")), 0o600);
        private_write(&shared.join("new/client.json"), b"{}").unwrap();
        assert_eq!(mode(&shared.join("new")), 0o700);
        assert_eq!(mode(&shared), 0o755);
    }
    #[test]
    fn new_files_never_replace_existing_ones() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("report.md");
        private_write_new(&path, b"first").unwrap();
        let error = private_write_new(&path, b"second").unwrap_err();
        assert_eq!(error.code, "invalid_argument");
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        private_write(&path, b"third").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"third");
        // A failed write leaves no temporary file behind.
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
