//! Local daemon: authentication, authorization, dispatch and lifecycle.
mod activity;
pub mod auth;
pub mod config;
mod service;
mod transfer;
use blob_ipc::{Error, Request, Result};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Write,
    sync::{Arc, Mutex},
};
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeServer as Stream;
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream as Stream};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    sync::{Notify, Semaphore},
};

#[cfg(windows)]
struct Listener {
    next: Stream,
    path: std::path::PathBuf,
}
#[cfg(windows)]
impl Listener {
    async fn accept(&mut self) -> std::io::Result<(Stream, ())> {
        self.next.connect().await?;
        // Never leave a gap in which another process could take the pipe name.
        let next = blob_fs::windows::pipe(&self.path, false)?;
        Ok((std::mem::replace(&mut self.next, next), ()))
    }
}

pub struct State {
    pub engine: blob_core::Engine,
    pub tokens: auth::Tokens,
    pub config: config::Config,
    pub stop: Notify,
    /// Open connections by token ID.
    sessions: Mutex<HashMap<String, usize>>,
    /// Outcome of the latest cleanup in this daemon process.
    cleanup: Mutex<Option<Value>>,
    journal: Mutex<activity::Journal>,
}
/// Connections the daemon serves at once, in total and for one token. The
/// second limit keeps one agent from locking out the others.
const MAX_SESSIONS: usize = 64;
const MAX_TOKEN_SESSIONS: usize = 16;
impl State {
    pub fn new(engine: blob_core::Engine, tokens: auth::Tokens, config: config::Config) -> Self {
        Self {
            engine,
            tokens,
            config,
            stop: Notify::new(),
            sessions: Mutex::default(),
            cleanup: Mutex::default(),
            journal: Mutex::default(),
        }
    }
    /// Collect garbage and record the outcome for `admin.status`.
    async fn clean_up(&self) -> Result<Value> {
        let result = self.engine.gc().await;
        let mut outcome = match &result {
            Ok(counts) => {
                json!({"ok":true,"tombstoned":counts["tombstoned"],"pruned":counts["pruned"]})
            }
            Err(e) => json!({"ok":false,"error":e.code}),
        };
        outcome["finished_at"] = json!(blob_core::now());
        *self.cleanup.lock().map_err(|_| Error::internal())? = Some(outcome);
        result
    }
}
/// One of a token's connections, released on drop.
struct Session {
    state: Arc<State>,
    token: String,
}
impl Session {
    fn open(state: &Arc<State>, token: &str) -> Result<Self> {
        let mut sessions = state.sessions.lock().map_err(|_| Error::internal())?;
        let open = sessions.entry(token.to_owned()).or_default();
        if *open >= MAX_TOKEN_SESSIONS {
            return Err(Error::new(
                "busy",
                "This token has too many open connections; close one or retry shortly",
            ));
        }
        *open += 1;
        Ok(Self {
            state: state.clone(),
            token: token.to_owned(),
        })
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut sessions) = self.state.sessions.lock()
            && let Some(open) = sessions.get_mut(&self.token)
        {
            *open -= 1;
            if *open == 0 {
                sessions.remove(&self.token);
            }
        }
    }
}
pub async fn run(master: Option<blob_crypto::Secret>) -> Result<()> {
    let home = blob_client::home()?;
    let socket = blob_client::socket()?;
    let cfg = config::Config::load()?;
    blob_backend::private_dir(&home.join("run")).map_err(|_| Error::internal())?;
    let lock_path = home.join("run/daemon.lock");
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let lock = opts.open(lock_path).map_err(|_| Error::internal())?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    let master = match master {
        Some(m) => m,
        None => config::load_master(&cfg)?,
    };
    let engine =
        blob_core::Engine::open(cfg.backend.open()?, &master, &home.join("cache.sqlite")).await?;
    if cfg.backend.kind == "s3" {
        blob_backend::probe(
            engine.backend.as_ref(),
            &format!(
                "probe/{}",
                hex::encode(
                    blob_crypto::random::<16>(&mut blob_crypto::OsEntropy)
                        .map_err(|_| Error::internal())?
                )
            ),
        )
        .await
        .map_err(blob_core::backend_error)?;
    }
    blob_backend::private_file(&home.join("cache.sqlite")).map_err(|_| Error::internal())?;
    let state = Arc::new(State::new(
        engine,
        auth::Tokens::open(&home.join("cache.sqlite"))?,
        cfg,
    ));
    // Finish a credential rotation interrupted after publishing its replacement.
    // Use the local credential, never an inherited agent BLOB_TOKEN.
    let admin = if home.join("admin.keyring").exists() {
        let account =
            std::fs::read_to_string(home.join("admin.keyring")).map_err(|_| Error::internal())?;
        blob_client::credential_entry(&account)
            .and_then(|entry| entry.get_password())
            .map_err(|_| Error::new("forbidden", "Admin keyring unavailable"))?
    } else {
        std::fs::read_to_string(home.join("admin.token"))
            .map_err(|_| Error::new("forbidden", "Admin credential unavailable"))?
    };
    let admin = zeroize::Zeroizing::new(admin);
    // Make a possibly interrupted file publication durable before revoking old tokens.
    config::sync_home()?;
    state.tokens.finalize_admin(admin.trim())?;
    if state.config.secret_mode == "keyring"
        && !home.join("admin.keyring").exists()
        && config::save_admin(&state.config, admin.trim()).is_err()
    {
        eprintln!("Admin keyring migration deferred; the existing credential remains usable.");
    }
    if home.join("admin.keyring").exists() {
        config::cleanup_legacy_admin();
    }
    #[cfg(windows)]
    let mut listener = Listener {
        next: blob_fs::windows::pipe(&socket, true).map_err(|_| Error::internal())?,
        path: socket,
    };
    #[cfg(unix)]
    let listener = {
        blob_backend::private_dir(socket.parent().ok_or_else(Error::internal)?)
            .map_err(|_| Error::internal())?;
        if socket.exists() {
            std::fs::remove_file(&socket).map_err(|_| Error::internal())?;
        }
        let listener = UnixListener::bind(&socket).map_err(|_| Error::internal())?;
        blob_fs::private_socket(&socket).map_err(|_| Error::internal())?;
        listener
    };
    config::private_write(
        &home.join("run/daemon.pid"),
        std::process::id().to_string().as_bytes(),
    )?;
    let slots = Arc::new(Semaphore::new(MAX_SESSIONS));
    let mut connections = tokio::task::JoinSet::new();
    // Cleanup reads every object record, which can take minutes on remote
    // storage. Run it beside the accept loop so that clients can still connect.
    let cleaner = state.clone();
    let cleanup = tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(600));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        timer.tick().await;
        loop {
            timer.tick().await;
            let _ = cleaner.clean_up().await;
        }
    });
    loop {
        tokio::select! {_ = state.stop.notified()=>break,_=tokio::signal::ctrl_c()=>break,accepted=listener.accept()=>{let(stream,_)=accepted.map_err(|_|Error::internal())?;let Ok(permit)=slots.clone().try_acquire_owned()else{continue};let s=state.clone();connections.spawn(async move{let _permit=permit;let _=serve(stream,s).await;});},Some(_)=connections.join_next(),if !connections.is_empty()=>{}}
    }
    cleanup.abort();
    let _ = cleanup.await;
    connections.abort_all();
    while connections.join_next().await.is_some() {}
    drop(listener);
    // Close the engine and auth connections before signalling completion.
    drop(state);
    #[cfg(unix)]
    let _ = std::fs::remove_file(socket);
    let _ = std::fs::remove_file(home.join("run/daemon.pid"));
    drop(lock);
    Ok(())
}
async fn send(stream: &mut BufReader<Stream>, id: Value, value: Result<Value>) -> Result<()> {
    let mut b =
        serde_json::to_vec(&blob_ipc::response(id, value)).map_err(|_| Error::internal())?;
    b.push(b'\n');
    stream
        .get_mut()
        .write_all(&b)
        .await
        .map_err(|_| Error::internal())
}
async fn serve(stream: Stream, state: Arc<State>) -> Result<()> {
    let mut stream = BufReader::new(stream);
    let first = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        blob_client::read_frame(&mut stream),
    )
    .await
    .map_err(|_| Error::new("forbidden", "Authentication required"))??
    .ok_or_else(Error::internal)?;
    let first: Request =
        serde_json::from_value(first).map_err(|_| Error::invalid("Invalid request"))?;
    if first.method != "auth.hello" || first.jsonrpc != "2.0" {
        send(
            &mut stream,
            first.id,
            Err(Error::new("forbidden", "First request must be auth.hello")),
        )
        .await?;
        return Ok(());
    }
    let token = first.params["token"].as_str().unwrap_or("");
    let who = match state.tokens.authenticate(token) {
        Ok(w) => w,
        Err(e) => {
            // Answer the client even if the journal cannot be written.
            let _ = state.audit_rejection(token, &e);
            send(&mut stream, first.id, Err(e)).await?;
            return Ok(());
        }
    };
    let _session = match Session::open(&state, &who.id) {
        Ok(session) => session,
        Err(e) => {
            send(&mut stream, first.id, Err(e)).await?;
            return Ok(());
        }
    };
    send(
        &mut stream,
        first.id,
        Ok(json!({"authenticated":true,"name":who.name})),
    )
    .await?;
    let mut check = tokio::time::interval(std::time::Duration::from_millis(250));
    loop {
        let Some(frame) =
            authenticated_frame(&mut stream, &state.tokens, &who.id, &mut check).await?
        else {
            break;
        };
        let request: Request =
            serde_json::from_value(frame).map_err(|_| Error::invalid("Invalid request"))?;
        if !state.tokens.valid(&who.id)? {
            send(
                &mut stream,
                request.id,
                Err(Error::new("forbidden", "Token revoked or expired")),
            )
            .await?;
            break;
        }
        let audit_method = if request.method == "mcp.call" {
            service::broker_method(request.params["name"].as_str().unwrap_or(""))
                .unwrap_or("unknown")
        } else {
            request.method.as_str()
        };
        let result = if request.jsonrpc != "2.0" {
            Err(Error::invalid("Expected JSON-RPC 2.0"))
        } else if let Err(error) = blob_ipc::validate_run_id(request.run_id.as_deref()) {
            Err(error)
        } else {
            state.dispatch(&who, &request.method, request.params).await
        };
        state.audit(&who, audit_method, request.run_id.as_deref(), &result)?;
        let stopping = request.method == "admin.stop" && result.is_ok();
        send(&mut stream, request.id, result).await?;
        if stopping {
            state.stop.notify_one();
            break;
        }
    }
    Ok(())
}
async fn authenticated_frame<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    tokens: &auth::Tokens,
    id: &str,
    check: &mut tokio::time::Interval,
) -> Result<Option<Value>> {
    // read_frame owns its partial buffer. Keep that future alive across timer
    // ticks, otherwise selecting the timer can silently discard consumed bytes.
    let frame = blob_client::read_frame(reader);
    tokio::pin!(frame);
    loop {
        tokio::select! {
            value = &mut frame => return value,
            _ = check.tick() => if !tokens.valid(id)? { return Ok(None); },
        }
    }
}

impl State {
    fn audit(
        &self,
        who: &auth::Identity,
        method: &str,
        run_id: Option<&str>,
        result: &Result<Value>,
    ) -> Result<()> {
        let op = match method {
            "obj.put" | "obj.get" | "obj.list" | "obj.stat" | "obj.versions" | "obj.restore"
            | "obj.delete" | "ckpt.save" | "ckpt.resume" | "ns.list" | "ns.config"
            | "token.create" | "token.list" | "token.revoke" | "token.rotate_admin"
            | "admin.status" | "admin.gc" | "admin.doctor" | "admin.import" | "admin.export"
            | "admin.stop" | "admin.audit" | "mcp.tools" => method,
            _ => "unknown",
        };
        let success = result.as_ref().ok();
        let object_id = success
            .and_then(|v| v["uri"].as_str())
            .and_then(|uri| uri.rsplit('/').next())
            .map(|id| id.split('@').next().unwrap_or(id));
        let entry = json!({"ts":blob_core::now(),"token_id":who.id,"agent":who.name,"op":op,
        "object_id":object_id,
        "run_id":run_id.filter(|id| blob_ipc::validate_run_id(Some(id)).is_ok()),
        "version":success.and_then(|v|v.get("version")),"result":result.as_ref().map_or_else(|e|e.code.as_str(),|_|"ok")});
        self.journal
            .lock()
            .map_err(|_| Error::internal())?
            .append(&blob_client::home()?, &entry)
    }
    /// Record a failed sign-in. It names the agent only when the token was once
    /// valid, and never includes what the client sent.
    fn audit_rejection(&self, token: &str, error: &Error) -> Result<()> {
        let former = self.tokens.former(token)?;
        let (id, agent) = former.unzip();
        let mut journal = self.journal.lock().map_err(|_| Error::internal())?;
        let Some(omitted) = journal.admit_rejection(std::time::Instant::now()) else {
            return Ok(());
        };
        let mut entry = json!({"ts":blob_core::now(),"token_id":id,"agent":agent,"op":"auth.hello","result":error.code});
        if omitted > 0 {
            entry["omitted"] = json!(omitted);
        }
        journal.append(&blob_client::home()?, &entry)
    }
}
pub async fn start() -> Result<()> {
    let token = blob_client::token()?;
    match blob_client::Client::connect(&token, false).await {
        Ok(_) => return Ok(()),
        Err(error) if error.code != "daemon_unavailable" => return Err(error),
        Err(_) => {}
    }
    let cfg = config::Config::load()?;
    let master = config::load_master(&cfg)?;
    let binary = std::env::current_exe().map_err(|_| Error::internal())?;
    let mut command = std::process::Command::new(binary);
    #[cfg(windows)]
    blob_fs::windows::detach(&mut command);
    let mut child = command
        .args(["daemon", "run", "--unlock-stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| Error::internal())?;
    child
        .stdin
        .take()
        .ok_or_else(Error::internal)?
        .write_all(master.as_ref())
        .map_err(|_| Error::internal())?;
    for _ in 0..30 {
        match blob_client::Client::connect(&token, false).await {
            Ok(_) => return Ok(()),
            Err(error) if error.code != "daemon_unavailable" => return Err(error),
            Err(_) => {}
        }
        if child
            .try_wait()
            .map_err(|_| Error::internal())?
            .is_some_and(|status| !status.success())
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err(Error::new("daemon_unavailable", "Daemon could not start"))
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use std::{path::Path, time::Duration};

    #[tokio::test]
    async fn timer_checks_preserve_fragmented_messages() {
        let tokens = auth::Tokens::open(Path::new(":memory:")).unwrap();
        let (_, identity) = tokens
            .create(
                "reader",
                vec![auth::Scope::parse("**:r").unwrap()],
                None,
                false,
            )
            .unwrap();
        let (mut writer, reader) = tokio::io::duplex(16);
        let mut reader = BufReader::new(reader);
        let mut check = tokio::time::interval(Duration::from_millis(1));
        let sender = async {
            writer.write_all(b"{\"value\":").await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            writer.write_all(b"7}\n{\"value\":8}\n").await.unwrap();
        };
        let receiver = async {
            assert_eq!(
                authenticated_frame(&mut reader, &tokens, &identity.id, &mut check)
                    .await
                    .unwrap(),
                Some(json!({"value":7}))
            );
            assert_eq!(
                authenticated_frame(&mut reader, &tokens, &identity.id, &mut check)
                    .await
                    .unwrap(),
                Some(json!({"value":8}))
            );
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(sender, receiver);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn revocation_interrupts_an_incomplete_message() {
        let tokens = auth::Tokens::open(Path::new(":memory:")).unwrap();
        let (_, identity) = tokens
            .create(
                "reader",
                vec![auth::Scope::parse("**:r").unwrap()],
                None,
                false,
            )
            .unwrap();
        let (mut writer, reader) = tokio::io::duplex(16);
        let mut reader = BufReader::new(reader);
        writer.write_all(b"{\"value\":").await.unwrap();
        let mut check = tokio::time::interval(Duration::from_millis(1));
        let revoke = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            tokens.revoke("reader").unwrap();
        };
        let receive = authenticated_frame(&mut reader, &tokens, &identity.id, &mut check);
        let (_, result) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(revoke, receive)
        })
        .await
        .unwrap();
        assert!(result.unwrap().is_none());
    }
}
