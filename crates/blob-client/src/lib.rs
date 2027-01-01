//! Authenticated JSON-RPC client shared by CLI, MCP and Python.
use blob_ipc::{Error, Request, Result};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
static CREDENTIAL_STORE: std::sync::LazyLock<keyring::Result<()>> =
    std::sync::LazyLock::new(|| {
        #[cfg(target_os = "linux")]
        let store = dbus_secret_service_keyring_store::Store::new()?;
        #[cfg(target_os = "macos")]
        let store = apple_native_keyring_store::keychain::Store::new()?;
        #[cfg(target_os = "windows")]
        let store = windows_native_keyring_store::Store::new()?;
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            keyring::set_default_store(store);
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        Err(keyring::Error::NoDefaultStore)
    });
pub fn credential_entry(locker_id: &str) -> keyring::Result<keyring::Entry> {
    if CREDENTIAL_STORE.is_err() {
        return Err(keyring::Error::NoDefaultStore);
    }
    #[cfg(windows)]
    {
        keyring::Entry::new_with_modifiers(
            "blob.locker",
            locker_id,
            &[("persistence", "Local")].into(),
        )
    }
    #[cfg(not(windows))]
    keyring::Entry::new("blob.locker", locker_id)
}
/// The user's own home directory, independent of BLOB_HOME.
pub fn user_home() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_owned())
}
pub fn home() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("BLOB_HOME") {
        return std::path::absolute(p).map_err(|_| Error::invalid("Invalid BLOB_HOME"));
    }
    user_home()
        .map(|home| home.join(".blob"))
        .ok_or_else(|| Error::invalid("Cannot locate home directory; set BLOB_HOME"))
}
#[cfg(windows)]
pub fn socket() -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    use std::os::windows::ffi::OsStrExt;
    let sid = blob_fs::windows::user_sid().map_err(|_| Error::internal())?;
    let path = std::fs::canonicalize(home()?)
        .map_err(|_| Error::new("daemon_unavailable", "Cannot locate locker"))?;
    let mut hash = Sha256::new();
    hash.update(sid);
    hash.update([0]);
    hash.update(
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    Ok(format!(r"\\.\pipe\blob-lockerd-{}", hex::encode(hash.finalize())).into())
}
#[cfg(unix)]
pub fn socket() -> Result<PathBuf> {
    let path = if std::env::var_os("BLOB_HOME").is_none()
        && let Some(r) = std::env::var_os("XDG_RUNTIME_DIR")
    {
        PathBuf::from(r).join("blob/lockerd.sock")
    } else {
        home()?.join("run/lockerd.sock")
    };
    // Use the platform's sockaddr_un limit, including the terminating NUL.
    // Constructing the address does not create a socket or touch the filesystem.
    #[cfg(unix)]
    std::os::unix::net::SocketAddr::from_pathname(&path).map_err(|_| {
        Error::invalid(format!(
            "Daemon socket path is too long ({} bytes). Use a shorter BLOB_HOME or XDG_RUNTIME_DIR.",
            path.as_os_str().len()
        ))
    })?;
    Ok(path)
}
pub fn token() -> Result<String> {
    if let Ok(t) = std::env::var("BLOB_TOKEN") {
        return Ok(t);
    }
    match std::fs::read_to_string(home()?.join("admin.keyring")) {
        Ok(account) => {
            return credential_entry(&account)
                .and_then(|entry| entry.get_password())
                .map_err(|_| Error::new("forbidden", "Admin keyring is locked or unavailable"));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(Error::new(
                "forbidden",
                "Cannot read admin credential location",
            ));
        }
    }
    std::fs::read_to_string(home()?.join("admin.token"))
        .map(|s| s.trim().into())
        .map_err(|_| Error::new("forbidden", "No token; set BLOB_TOKEN or run blob init"))
}
pub async fn read_frame<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Value>> {
    let mut data = Vec::new();
    let n = reader
        .take((blob_ipc::MAX_FRAME + 1) as u64)
        .read_until(b'\n', &mut data)
        .await
        .map_err(|_| Error::new("daemon_unavailable", "Connection closed"))?;
    if n == 0 {
        return Ok(None);
    }
    if data.len() > blob_ipc::MAX_FRAME || data.last() != Some(&b'\n') {
        return Err(Error::invalid("IPC frame too large or truncated"));
    }
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|_| Error::invalid("Invalid JSON-RPC message"))
}
#[cfg(unix)]
type LocalStream = tokio::net::UnixStream;
#[cfg(windows)]
type LocalStream = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(unix)]
async fn open_stream(path: &std::path::Path) -> std::io::Result<LocalStream> {
    LocalStream::connect(path).await
}
#[cfg(windows)]
async fn open_stream(path: &std::path::Path) -> std::io::Result<LocalStream> {
    for attempt in 0..=20 {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            Err(e) if e.raw_os_error() == Some(231) && attempt < 20 => {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await
            }
            result => return result,
        }
    }
    unreachable!()
}
pub struct Client {
    stream: BufReader<LocalStream>,
    next: u64,
}
impl Client {
    /// Connect and authenticate. A token at its connection limit is retried
    /// for about three seconds, because most connections serve a single call.
    pub async fn connect(token: &str, autostart: bool) -> Result<Self> {
        for delay in [50, 100, 200, 400, 800, 1600] {
            match Self::connect_once(token, autostart).await {
                Err(e) if e.code == "busy" => {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await
                }
                result => return result,
            }
        }
        Self::connect_once(token, autostart).await
    }
    async fn connect_once(token: &str, autostart: bool) -> Result<Self> {
        let path = socket()?;
        let mut stream = open_stream(&path).await;
        if stream.is_err() && autostart {
            let binary = std::env::var_os("BLOB_BINARY")
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .filter(|path| {
                            path.file_name().is_some_and(|name| {
                                name.eq_ignore_ascii_case(if cfg!(windows) {
                                    "blob.exe"
                                } else {
                                    "blob"
                                })
                            })
                        })
                        .map(|path| path.into_os_string())
                })
                .unwrap_or_else(|| "blob".into());
            let mut command = std::process::Command::new(binary);
            #[cfg(windows)]
            blob_fs::windows::detach(&mut command);
            let _ = command
                .args(["daemon", "run"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            for _ in 0..30 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                stream = open_stream(&path).await;
                if stream.is_ok() {
                    break;
                }
            }
        }
        let stream = stream.map_err(|_| {
            Error::new(
                "daemon_unavailable",
                "Daemon unavailable; run blob daemon start",
            )
        })?;
        #[cfg(windows)]
        blob_fs::windows::verify_pipe(&stream)
            .map_err(|_| Error::new("forbidden", "Cannot verify daemon owner"))?;
        #[cfg(unix)]
        if stream
            .peer_cred()
            .map_err(|_| Error::new("forbidden", "Cannot verify daemon owner"))?
            .uid()
            != blob_fs::current_uid()
        {
            return Err(Error::new(
                "forbidden",
                "Daemon belongs to a different user",
            ));
        }
        let mut c = Self {
            stream: BufReader::new(stream),
            next: 1,
        };
        c.call("auth.hello",json!({"token":token,"client_name":"blob-client","client_version":env!("CARGO_PKG_VERSION")})).await?;
        Ok(c)
    }
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let run_id = std::env::var("BLOB_RUN_ID").ok();
        blob_ipc::validate_run_id(run_id.as_deref())?;
        let id = self.next;
        self.next += 1;
        let request = Request {
            jsonrpc: "2.0".into(),
            id: json!(id),
            method: method.into(),
            params,
            run_id,
        };
        let mut b = serde_json::to_vec(&request).map_err(|_| Error::internal())?;
        if b.len() > blob_ipc::MAX_FRAME {
            return Err(Error::new("too_large", "Request exceeds IPC limit"));
        }
        b.push(b'\n');
        self.stream
            .get_mut()
            .write_all(&b)
            .await
            .map_err(|_| Error::new("daemon_unavailable", "Daemon disconnected"))?;
        let response = read_frame(&mut self.stream)
            .await?
            .ok_or_else(|| Error::new("forbidden", "Connection closed or token revoked"))?;
        if response["id"] != id {
            return Err(Error::internal());
        }
        if let Some(error) = response.get("error") {
            return Err(
                serde_json::from_value(error["data"].clone()).unwrap_or_else(|_| Error::internal())
            );
        }
        response.get("result").cloned().ok_or_else(Error::internal)
    }
}
pub async fn call(method: &str, params: Value) -> Result<Value> {
    Client::connect(&token()?, true)
        .await?
        .call(method, params)
        .await
}
