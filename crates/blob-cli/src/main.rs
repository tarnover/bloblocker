use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use blob_ipc::{Error, Result};
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::PathBuf,
};
mod connect;
mod inspection;
mod opencode;
mod recovery;
mod skill;
mod symbiont;
#[derive(Parser)]
#[command(
    name = "blob",
    version,
    about = "Your agents change. Your memory stays."
)]
struct Cli {
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Init(Init),
    Connect {
        /// Client: claude-desktop, claude-code, codex, opencode, cursor, pi, antigravity, symbiont or print.
        client: String,
        /// OpenCode config format; otherwise detect existing config or installed CLI.
        #[arg(long, value_enum)]
        opencode_format: Option<opencode::Format>,
        #[arg(long)]
        scope: Vec<String>,
        #[arg(long)]
        scope_preset: Option<String>,
        #[arg(long)]
        config_file: Option<PathBuf>,
        /// Symbiont: read an existing scoped token from this runtime environment variable.
        #[arg(long, conflicts_with_all = ["scope", "scope_preset"])]
        token_env: Option<String>,
        /// Install the bundled Blob handoff skill for this client.
        #[arg(long)]
        skill: bool,
        /// Skills root directory; Blob adds blob/SKILL.md below it.
        #[arg(long, requires = "skill")]
        skill_dir: Option<PathBuf>,
    },
    Status,
    Put {
        target: String,
        #[arg(default_value = "-")]
        file: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        ttl: Option<String>,
        #[arg(long)]
        if_version: Option<u64>,
        #[arg(long)]
        content_type: Option<String>,
    },
    Get {
        target: String,
        #[arg(long)]
        version: Option<u64>,
        #[arg(long)]
        lines: Option<String>,
        #[arg(long)]
        bytes: Option<String>,
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
        /// Replace the output file if it already exists.
        #[arg(long, requires = "output")]
        force: bool,
        #[arg(long)]
        include_deleted: bool,
    },
    Ls {
        namespace: Option<String>,
        #[arg(short = 'r', long)]
        recursive: bool,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        include_deleted: bool,
    },
    Log {
        /// Object history; omit for local daemon activity (admin only).
        target: Option<String>,
        #[arg(long, conflicts_with = "target")]
        agent: Option<String>,
        #[arg(long, conflicts_with = "target")]
        run_id: Option<String>,
        #[arg(long, conflicts_with = "target", default_value_t = 50, value_parser = clap::value_parser!(u64).range(1..=1000))]
        limit: u64,
    },
    /// Compare retained object versions; defaults to the latest two.
    Diff {
        target: String,
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        from: Option<u64>,
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        to: Option<u64>,
    },
    Restore {
        target: String,
        #[arg(long)]
        version: u64,
    },
    Rm {
        target: String,
    },
    Ckpt {
        #[command(subcommand)]
        command: Checkpoint,
    },
    Import {
        #[command(subcommand)]
        command: ImportCommand,
    },
    Export {
        dir: PathBuf,
        #[arg(long = "ns")]
        namespace: Option<String>,
    },
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
    Ns {
        #[command(subcommand)]
        command: NsCommand,
    },
    Phrase {
        #[command(subcommand)]
        command: PhraseCommand,
    },
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    Mcp,
    Gc,
    Doctor {
        #[arg(long)]
        backend_probe: bool,
        /// Authenticate legacy namespace keys from storage you trust. Upgrade all devices first.
        #[arg(long)]
        migrate_namespace_keys: bool,
        #[arg(long)]
        accept_rollback: Option<String>,
        /// Upgrade storage after stopping all other writers and keeping a backup.
        #[arg(long)]
        migrate_catalogues: bool,
        /// Trust the current storage snapshot without a saved freshness checkpoint.
        #[arg(long, conflicts_with = "import_checkpoint")]
        trust_storage: bool,
        /// Save a freshness checkpoint separately from your storage backend.
        #[arg(long)]
        export_checkpoint: Option<std::path::PathBuf>,
        /// Restore minimum known revisions from a trusted device's checkpoint.
        #[arg(long)]
        import_checkpoint: Option<std::path::PathBuf>,
        /// Clear local revision floors to accept a whole older backup explicitly.
        #[arg(long)]
        accept_storage_backup: bool,
    },
    Inspect {
        key: String,
    },
}
#[derive(Args)]
struct Init {
    #[arg(long)]
    recover: bool,
    #[arg(long, default_value = "local")]
    backend: String,
    #[arg(long)]
    path: Option<PathBuf>,
    #[arg(long)]
    bucket: Option<String>,
    #[arg(long, default_value = "")]
    prefix: String,
    #[arg(long)]
    endpoint: Option<String>,
    #[arg(long)]
    region: Option<String>,
    #[arg(long)]
    yes: bool,
    #[arg(long)]
    insecure_file_key: bool,
    #[arg(long, requires = "recover")]
    phrase_file: Option<PathBuf>,
}
#[derive(Subcommand)]
enum Checkpoint {
    Ls {
        #[arg(long)]
        include_done: bool,
    },
    Show {
        task: String,
        #[arg(long)]
        version: Option<u64>,
    },
}
#[derive(Subcommand)]
enum ImportCommand {
    Markdown {
        path: PathBuf,
        #[arg(long = "ns")]
        namespace: String,
        #[arg(long)]
        preset: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
}
#[derive(Subcommand)]
enum TokenCommand {
    Create {
        #[arg(long)]
        name: String,
        #[arg(long = "scope", required = true)]
        scopes: Vec<String>,
        #[arg(long)]
        expires: Option<String>,
    },
    Ls,
    Revoke {
        name: String,
    },
    /// Replace the local admin credential and revoke previous admin sessions.
    RotateAdmin,
}
#[derive(Subcommand)]
enum NsCommand {
    Ls,
    Config {
        namespace: String,
        #[arg(long)]
        default_ttl: Option<String>,
        #[arg(long)]
        max_versions: Option<u64>,
        #[arg(long)]
        max_object_size: Option<u64>,
        #[arg(long,action=clap::ArgAction::Set)]
        append_only: Option<bool>,
    },
}
#[derive(Subcommand)]
enum PhraseCommand {
    Show,
}
#[derive(Subcommand)]
enum DaemonCommand {
    Start,
    Stop,
    Status,
    Install,
    #[command(hide = true)]
    Run {
        #[arg(long)]
        unlock_stdin: bool,
    },
}
fn ref_params(target: &str) -> Result<Value> {
    if target.starts_with("blob://") {
        Ok(json!({"uri":target}))
    } else {
        let (ns, name) = target
            .rsplit_once('/')
            .ok_or_else(|| Error::invalid("Use namespace/name or blob:// URI"))?;
        Ok(json!({"namespace":ns,"name":name}))
    }
}
fn range(s: &str) -> Result<Value> {
    let (a, b) = s
        .split_once(':')
        .ok_or_else(|| Error::invalid("Range must be a:b"))?;
    Ok(json!([
        a.parse::<u64>()
            .map_err(|_| Error::invalid("Invalid range"))?,
        b.parse::<u64>()
            .map_err(|_| Error::invalid("Invalid range"))?
    ]))
}
async fn rpc(method: &str, p: Value) -> Result<Value> {
    lockerd::start().await?;
    blob_client::call(method, p).await
}
#[tokio::main]
async fn main() {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            if error.use_stderr() && std::env::args().any(|a| a == "--json") {
                println!("{}", json!({"error":Error::invalid(error.to_string())}));
            } else {
                let _ = error.print();
            }
            std::process::exit(error.exit_code());
        }
    };
    let json = cli.json;
    match run(cli).await {
        Ok(Some(v)) => {
            if json {
                println!("{v}")
            } else {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default())
            }
        }
        Ok(None) => {}
        Err(e) => {
            if json {
                println!("{}", json!({"error":e}))
            } else {
                eprintln!("{e}");
                if let Some(hint) = &e.hint {
                    eprintln!("{hint}")
                }
            }
            std::process::exit(e.exit_code());
        }
    }
}
async fn run(cli: Cli) -> Result<Option<Value>> {
    let json_output = cli.json;
    let value = match cli.command {
        Command::Init(args) => return init(args, json_output).await.map(Some),
        Command::Connect {
            client,
            opencode_format,
            scope,
            scope_preset,
            config_file,
            token_env,
            skill,
            skill_dir,
        } => {
            let skill_path = if skill {
                Some(skill::destination(
                    &client,
                    config_file.as_deref(),
                    skill_dir.as_deref(),
                )?)
            } else {
                None
            };
            if token_env.is_none() {
                lockerd::start().await?;
            }
            let mut connected = connect::connect(
                &client,
                scope,
                scope_preset.as_deref(),
                config_file.as_deref(),
                opencode_format,
                token_env.as_deref(),
            )
            .await?;
            if let Some(path) = skill_path
                && connected["configured"] == true
            {
                connected["skill"] = skill::install(&path)?;
                connected["next"] = json!(
                    "Restart the agent client, then ask it to use Blob to save or resume a task."
                );
            }
            connected
        }
        Command::Status => rpc("admin.status", json!({})).await?,
        Command::Put {
            target,
            file,
            name,
            tags,
            ttl,
            if_version,
            content_type,
        } => {
            let mut p = if let Some(name) = name {
                json!({"namespace":target,"name":name})
            } else {
                ref_params(&target)?
            };
            if p.get("uri").is_some() {
                return Err(Error::invalid("Put requires namespace/name"));
            }
            let mut content = Vec::new();
            if file == "-" {
                std::io::stdin()
                    .take(100 * 1024 * 1024 + 1)
                    .read_to_end(&mut content)
                    .map_err(|_| Error::internal())?;
            } else {
                let f = std::fs::File::open(file)
                    .map_err(|_| Error::invalid("Input file unavailable"))?;
                f.take(100 * 1024 * 1024 + 1)
                    .read_to_end(&mut content)
                    .map_err(|_| Error::internal())?;
            }
            if content.len() > 100 * 1024 * 1024 {
                return Err(Error::new("too_large", "Object exceeds 100 MiB"));
            }
            p["content"] = json!(B64.encode(content));
            p["encoding"] = json!("base64");
            p["tags"] = json!(tags);
            p["ttl"] = json!(ttl);
            p["if_version"] = json!(if_version);
            p["content_type"] = json!(content_type);
            rpc("obj.put", p).await?
        }
        Command::Get {
            target,
            version,
            lines,
            bytes,
            output,
            force,
            include_deleted,
        } => {
            if !force
                && output
                    .as_ref()
                    .is_some_and(|p| p.symlink_metadata().is_ok())
            {
                return Err(Error::invalid(
                    "Output file already exists; use --force to replace it",
                ));
            }
            let mut p = ref_params(&target)?;
            if let Some(v) = version {
                p["version"] = json!(v);
            }
            if let Some(s) = lines {
                p["lines"] = range(&s)?;
            }
            if let Some(s) = bytes {
                p["bytes"] = range(&s)?;
            }
            p["include_deleted"] = json!(include_deleted);
            p["max_tokens"] = json!(100 * 1024 * 1024 / 4);
            p["encoding"] = json!(if output.is_some() || !json_output {
                "base64"
            } else {
                "utf8"
            });
            let mut result = rpc("obj.get", p).await?;
            if let Some(path) = output {
                let content = B64
                    .decode(result["content"].as_str().ok_or_else(Error::internal)?)
                    .map_err(|_| Error::internal())?;
                if force {
                    lockerd::config::private_write(&path, &content)?;
                } else {
                    lockerd::config::private_write_new(&path, &content)?;
                }
                result
                    .as_object_mut()
                    .ok_or_else(Error::internal)?
                    .remove("content");
                result["saved_to"] = json!(path);
            } else if !json_output {
                let b = B64
                    .decode(result["content"].as_str().ok_or_else(Error::internal)?)
                    .map_err(|_| Error::internal())?;
                std::io::stdout()
                    .write_all(&b)
                    .map_err(|_| Error::internal())?;
                return Ok(None);
            }
            result
        }
        Command::Ls {
            namespace,
            recursive,
            tags,
            include_deleted,
        } => {
            let mut p = json!({"recursive":recursive,"tags":tags,"include_deleted":include_deleted,"limit":200});
            if let Some(ns) = namespace {
                p["namespace"] = json!(ns);
            }
            let mut result = rpc("obj.list", p.clone()).await?;
            while let Some(cursor) = result["next_cursor"].as_str().map(str::to_owned) {
                p["cursor"] = json!(cursor);
                let next = rpc("obj.list", p.clone()).await?;
                let more = next["objects"].as_array().cloned().unwrap_or_default();
                result["objects"]
                    .as_array_mut()
                    .ok_or_else(Error::internal)?
                    .extend(more);
                result["next_cursor"] = next["next_cursor"].clone();
            }
            result
        }
        Command::Log {
            target,
            agent,
            run_id,
            limit,
        } => {
            let value = if let Some(target) = target {
                rpc("obj.versions", ref_params(&target)?).await?
            } else {
                rpc(
                    "admin.audit",
                    json!({"agent":agent,"run_id":run_id,"limit":limit}),
                )
                .await?
            };
            if !json_output {
                inspection::print_log(&value);
                return Ok(None);
            }
            value
        }
        Command::Diff { target, from, to } => {
            let value = inspection::diff(ref_params(&target)?, from, to).await?;
            if !json_output {
                inspection::print_diff(&value);
                return Ok(None);
            }
            value
        }
        Command::Restore { target, version } => {
            let mut p = ref_params(&target)?;
            p["version"] = json!(version);
            rpc("obj.restore", p).await?
        }
        Command::Rm { target } => rpc("obj.delete", ref_params(&target)?).await?,
        Command::Ckpt { command } => match command {
            Checkpoint::Ls { include_done } => {
                rpc(
                    "ckpt.resume",
                    json!({"include_done":include_done,"limit":50}),
                )
                .await?
            }
            Checkpoint::Show { task, version } => {
                let mut p = json!({"task":task});
                if let Some(v) = version {
                    p["version"] = json!(v);
                }
                rpc("ckpt.resume", p).await?
            }
        },
        Command::Import {
            command:
                ImportCommand::Markdown {
                    path,
                    namespace,
                    preset,
                    dry_run,
                },
        } => {
            let path =
                std::fs::canonicalize(path).map_err(|_| Error::invalid("Input path not found"))?;
            rpc("admin.import",json!({"path":path,"namespace":namespace,"preset":preset,"dry_run":dry_run,"cwd":std::env::current_dir().map_err(|_|Error::internal())?})).await?
        }
        Command::Export { dir, namespace } => {
            let path =
                std::path::absolute(dir).map_err(|_| Error::invalid("Invalid export path"))?;
            rpc("admin.export", json!({"path":path,"namespace":namespace})).await?
        }
        Command::Token { command } => match command {
            TokenCommand::Create {
                name,
                scopes,
                expires,
            } => {
                rpc(
                    "token.create",
                    json!({"name":name,"scopes":scopes,"expires":expires}),
                )
                .await?
            }
            TokenCommand::RotateAdmin => rpc("token.rotate_admin", json!({})).await?,
            TokenCommand::Ls => rpc("token.list", json!({})).await?,
            TokenCommand::Revoke { name } => rpc("token.revoke", json!({"name":name})).await?,
        },
        Command::Ns { command } => match command {
            NsCommand::Ls => rpc("ns.list", json!({})).await?,
            NsCommand::Config {
                namespace,
                default_ttl,
                max_versions,
                max_object_size,
                append_only,
            } => {
                let mut p = json!({"namespace":namespace});
                if let Some(v) = default_ttl {
                    p["default_ttl"] = if v == "none" { Value::Null } else { json!(v) };
                }
                if let Some(v) = max_versions {
                    p["max_versions"] = json!(v);
                }
                if let Some(v) = max_object_size {
                    p["max_object_size"] = json!(v);
                }
                if let Some(v) = append_only {
                    p["append_only"] = json!(v);
                }
                rpc("ns.config", p).await?
            }
        },
        Command::Phrase {
            command: PhraseCommand::Show,
        } => {
            use std::io::IsTerminal;
            if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
                return Err(Error::new(
                    "forbidden",
                    "Recovery phrase display requires an interactive terminal",
                ));
            }
            eprint!("Type 'show my phrase': ");
            std::io::stderr().flush().map_err(|_| Error::internal())?;
            let mut s = String::new();
            std::io::stdin()
                .read_line(&mut s)
                .map_err(|_| Error::internal())?;
            if s.trim() != "show my phrase" {
                return Err(Error::new("forbidden", "Confirmation did not match"));
            }
            let cfg = lockerd::config::Config::load()?;
            let secret = lockerd::config::load_master(&cfg)?;
            json!({"phrase":*blob_crypto::phrase(&secret).map_err(|_|Error::internal())?})
        }
        Command::Daemon { command } => match command {
            DaemonCommand::Run { unlock_stdin } => {
                let secret = if unlock_stdin {
                    let mut b = blob_crypto::Secret::new([0; 32]);
                    std::io::stdin()
                        .read_exact(b.as_mut())
                        .map_err(|_| Error::internal())?;
                    Some(b)
                } else {
                    None
                };
                lockerd::run(secret).await?;
                return Ok(None);
            }
            DaemonCommand::Start => {
                lockerd::start().await?;
                json!({"daemon":"running"})
            }
            DaemonCommand::Stop => {
                let token = blob_client::token()?;
                let mut client = blob_client::Client::connect(&token, false).await?;
                let pid_file = blob_client::home()?.join("run/daemon.pid");
                let pid = std::fs::read(&pid_file).map_err(|_| Error::internal())?;
                let response = client.call("admin.stop", json!({})).await?;
                drop(client);
                // The RPC acknowledges the request before shutdown drains
                // sessions and releases SQLite handles. Wait for that daemon.
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    loop {
                        match std::fs::read(&pid_file) {
                            Ok(current) if current == pid => {
                                tokio::time::sleep(std::time::Duration::from_millis(20)).await
                            }
                            Ok(_) => return Ok(()),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                            Err(_) => return Err(Error::internal()),
                        }
                    }
                })
                .await
                .map_err(|_| Error::new("daemon_unavailable", "Daemon shutdown timed out"))??;
                response
            }
            DaemonCommand::Status => {
                let running = blob_client::Client::connect(&blob_client::token()?, false)
                    .await
                    .is_ok();
                json!({"daemon":if running{"running"}else{"stopped"}})
            }
            DaemonCommand::Install => connect::install_daemon()?,
        },
        Command::Mcp => {
            blob_mcp::run().await?;
            return Ok(None);
        }
        Command::Gc => {
            let value = rpc("admin.gc", json!({})).await?;
            if !json_output {
                println!(
                    "Expired objects: {}. Pruned versions: {}.",
                    value["tombstoned"], value["pruned"]
                );
                return Ok(None);
            }
            value
        }
        Command::Doctor {
            backend_probe,
            migrate_namespace_keys,
            accept_rollback,
            migrate_catalogues,
            trust_storage,
            export_checkpoint,
            import_checkpoint,
            accept_storage_backup,
        } => {
            let checkpoint = import_checkpoint
                .map(|path| {
                    std::fs::read(path)
                        .map(|bytes| B64.encode(bytes))
                        .map_err(|_| Error::invalid("Cannot read checkpoint"))
                })
                .transpose()?;
            let mut result = rpc("admin.doctor", json!({
                "backend_probe":backend_probe, "accept_rollback":accept_rollback,
                "migrate_namespace_keys":migrate_namespace_keys, "migrate_catalogues":migrate_catalogues,
                "trust_storage":trust_storage, "import_checkpoint":checkpoint,
                "export_checkpoint":export_checkpoint.is_some(), "accept_storage_backup":accept_storage_backup,
            })).await?;
            if let Some(path) = export_checkpoint {
                let encoded = result
                    .as_object_mut()
                    .and_then(|v| v.remove("checkpoint"))
                    .ok_or_else(Error::internal)?;
                let bytes = B64
                    .decode(encoded.as_str().ok_or_else(Error::internal)?)
                    .map_err(|_| Error::internal())?;
                use std::io::Write;
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options
                    .open(&path)
                    .map_err(|_| Error::invalid("Cannot create checkpoint; choose a new file"))?;
                blob_backend::private_file(&path).map_err(|_| Error::internal())?;
                file.write_all(&bytes)
                    .and_then(|_| file.sync_all())
                    .map_err(|_| Error::internal())?;
                result["checkpoint_saved"] = json!(true);
            }
            result
        }
        Command::Inspect { key } => {
            let bytes = if std::path::Path::new(&key).is_file() {
                std::fs::read(&key).map_err(|_| Error::invalid("Cannot read file"))?
            } else {
                let cfg = lockerd::config::Config::load()?;
                cfg.backend
                    .open()?
                    .get(&key)
                    .await
                    .map_err(|_| Error::new("backend_unavailable", "Cannot read backend"))?
                    .ok_or_else(|| Error::new("not_found", "Backend key not found"))?
                    .0
                    .to_vec()
            };
            let (kind, padded) = blob_format::inspect(&bytes).map_err(|_| Error::integrity())?;
            json!({"magic":"BLOB","format_version":1,"kind":kind,"suite_id":1,"suite":"BLOB-XWING-XCHACHA-v1","bytes":bytes.len(),"padded":padded})
        }
    };
    Ok(Some(value))
}
async fn init(args: Init, json_output: bool) -> Result<Value> {
    let home = blob_client::home()?;
    // Unix paths can be checked before setup; Windows pipe names need an existing home.
    #[cfg(unix)]
    blob_client::socket()?;
    if home.join("config.toml").exists() {
        return Err(Error::invalid("This BLOB_HOME is already initialized"));
    }
    let backend_config = lockerd::config::BackendConfig {
        kind: args.backend,
        path: Some(
            std::path::absolute(args.path.unwrap_or_else(|| home.join("store")))
                .map_err(|_| Error::invalid("Invalid backend path"))?,
        ),
        bucket: args.bucket,
        prefix: args.prefix,
        endpoint: args.endpoint,
        region: args.region,
    };
    let backend = backend_config.open()?;
    let master = if args.recover {
        let phrase = if let Some(path) = args.phrase_file {
            zeroize::Zeroizing::new(
                std::fs::read_to_string(path)
                    .map_err(|_| Error::invalid("Cannot read phrase file"))?,
            )
        } else {
            zeroize::Zeroizing::new(
                rpassword::prompt_password("24-word recovery phrase: ")
                    .map_err(|_| Error::invalid("Cannot read phrase"))?,
            )
        };
        blob_crypto::from_phrase(phrase.trim())
            .map_err(|_| Error::invalid("Invalid recovery phrase"))?
    } else {
        lockerd::config::env_master()?.unwrap_or(blob_crypto::Secret::new(
            blob_crypto::random(&mut blob_crypto::OsEntropy).map_err(|_| Error::internal())?,
        ))
    };
    let phrase = blob_crypto::phrase(&master).map_err(|_| Error::internal())?;
    let recovered_id = if args.recover {
        Some(
            blob_core::Engine::open(backend.clone(), &master, std::path::Path::new(":memory:"))
                .await
                .map_err(|_| {
                    Error::new(
                        "integrity_error",
                        "Recovery phrase does not match this locker, or backend is invalid",
                    )
                })?
                .locker_id,
        )
    } else {
        if backend
            .get("locker.json")
            .await
            .map_err(blob_core::backend_error)?
            .is_some()
        {
            return Err(Error::invalid(
                "Backend already contains a locker; use --recover",
            ));
        }
        None
    };
    if !json_output && !args.recover {
        recovery::show(phrase.as_str()).map_err(|_| Error::internal())?;
    }
    if !args.yes && !args.recover {
        if json_output {
            return Err(Error::invalid("Use --yes with --json initialization"));
        }
        let words = phrase.split_whitespace().collect::<Vec<_>>();
        for index in [2, 16] {
            eprint!("Word #{}: ", index + 1);
            std::io::stderr().flush().map_err(|_| Error::internal())?;
            let mut answer = zeroize::Zeroizing::new(String::new());
            std::io::stdin()
                .read_line(&mut answer)
                .map_err(|_| Error::internal())?;
            if answer.trim() != words[index] {
                return Err(Error::invalid(
                    "Recovery word did not match; nothing was created",
                ));
            }
        }
    }
    blob_backend::private_dir(&home).map_err(|_| Error::internal())?;
    // Save the master before creating backend objects, so a later setup failure remains recoverable.
    let id = if let Some(id) = recovered_id {
        hex::encode(id)
    } else {
        hex::encode(
            blob_crypto::random::<16>(&mut blob_crypto::OsEntropy)
                .map_err(|_| Error::internal())?,
        )
    };
    let mut cfg = lockerd::config::Config {
        locker_id: id,
        backend: backend_config,
        secret_mode: String::new(),
        mcp: Default::default(),
    };
    lockerd::config::save_master(&mut cfg, &master, args.insecure_file_key)?;
    let engine = if args.recover {
        blob_core::Engine::open(backend, &master, &home.join("cache.sqlite")).await?
    } else {
        blob_core::Engine::init_with_id(
            backend,
            &master,
            &home.join("cache.sqlite"),
            hex::decode(&cfg.locker_id)
                .map_err(|_| Error::internal())?
                .try_into()
                .map_err(|_| Error::internal())?,
        )
        .await?
    };
    cfg.locker_id = hex::encode(engine.locker_id);
    cfg.save()?;
    blob_backend::private_file(&home.join("cache.sqlite")).map_err(|_| Error::internal())?;
    let tokens = lockerd::auth::Tokens::open(&home.join("cache.sqlite"))?;
    let (token, _) = tokens.create(
        "admin",
        vec![lockerd::auth::Scope::parse("**:rwd")?],
        None,
        true,
    )?;
    lockerd::config::save_admin(&cfg, &token)?;
    lockerd::start().await.map_err(|mut error| {
        error.hint = Some(
            "The locker is initialized. Keep this home and store. Retry with 'blob daemon start', then use 'blob phrase show' privately to retrieve the recovery phrase.".into(),
        );
        error
    })?;
    if args.recover && !engine.storage_trusted()? && !json_output {
        println!(
            "Recovered read access. Before writing, import a checkpoint with blob doctor --import-checkpoint FILE, or explicitly trust this storage with blob doctor --trust-storage."
        );
    }
    if !json_output {
        println!(
            "Locker created.\nNext: blob connect claude-code\n      blob connect codex\n      blob connect opencode"
        );
    }
    let mut result = json!({"initialized":true,"recovered":args.recover,"locker_id":cfg.locker_id,"backend":cfg.backend,"daemon":"running"});
    if json_output && !args.recover {
        result["recovery_phrase"] = json!(phrase.as_str());
    }
    Ok(result)
}
