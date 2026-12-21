use blob_ipc::{Error, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) fn pi_config_dir() -> Result<PathBuf> {
    let home = directories::BaseDirs::new()
        .ok_or_else(Error::internal)?
        .home_dir()
        .to_owned();
    let path = std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".pi/agent"));
    Ok(match path.strip_prefix("~") {
        Ok(relative) => home.join(relative),
        Err(_) => path,
    })
}

pub(crate) fn backup(p: &Path) -> Result<Option<PathBuf>> {
    if !p.exists() {
        return Ok(None);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::internal())?
        .as_nanos();
    let path = PathBuf::from(format!("{}.blob-backup-{stamp}", p.display()));
    let mut source =
        std::fs::File::open(p).map_err(|_| Error::invalid("Cannot read client config"))?;
    let mut backup = std::fs::File::create_new(&path)
        .map_err(|_| Error::invalid("Cannot back up client config"))?;
    blob_backend::private_file(&path).map_err(|_| Error::internal())?;
    std::io::copy(&mut source, &mut backup)
        .and_then(|_| backup.sync_all())
        .map_err(|_| Error::invalid("Cannot back up client config"))?;
    Ok(Some(path))
}
pub async fn connect(
    client: &str,
    mut scopes: Vec<String>,
    preset: Option<&str>,
    config_file: Option<&Path>,
    opencode_format: Option<crate::opencode::Format>,
    token_env: Option<&str>,
) -> Result<Value> {
    if ![
        "claude-code",
        "codex",
        "opencode",
        "cursor",
        "pi",
        "antigravity",
        "claude-desktop",
        "print",
        "symbiont",
    ]
    .contains(&client)
    {
        return Err(Error::invalid(
            "Unknown client; use claude-code, codex, opencode, cursor, pi, antigravity, claude-desktop, symbiont or print",
        ));
    }
    if opencode_format.is_some() && client != "opencode" {
        return Err(Error::invalid(
            "--opencode-format requires the opencode client",
        ));
    }
    // Validate config before creating or revoking any connection token.
    let symbiont = if client == "symbiont" {
        Some(crate::symbiont::Config::load(config_file)?)
    } else {
        None
    };
    if let Some(name) = token_env {
        if name.is_empty()
            || name.len() > 128
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(Error::invalid("Invalid token environment variable name"));
        }
        if !scopes.is_empty() || preset.is_some() {
            return Err(Error::invalid(
                "--token-env uses an existing scoped token; omit scope options",
            ));
        }
        return symbiont
            .ok_or_else(|| Error::invalid("--token-env requires the symbiont client"))?
            .write(None, Some(name));
    }
    let opencode = if client == "opencode" {
        Some(crate::opencode::Config::load(config_file, opencode_format).await?)
    } else {
        None
    };
    // MCP environment values must be strings; OsString serializes as a platform-tagged map.
    let home = std::env::var_os("BLOB_HOME")
        .map(|_| {
            let p = blob_client::home()?.into_os_string();
            p.into_string().map_err(|_| {
                Error::invalid("BLOB_HOME must be valid UTF-8 for MCP client configuration")
            })
        })
        .transpose()?;
    if preset.is_some_and(|value| value != "safe") {
        return Err(Error::invalid("Unknown scope preset"));
    }
    if preset.is_some() && !scopes.is_empty() {
        return Err(Error::invalid("Use --scope or --scope-preset"));
    }
    if scopes.is_empty() {
        scopes = vec![
            "projects/**:rw".into(),
            "checkpoints:rw".into(),
            "getting-started:rw".into(),
            "memory/**:r".into(),
        ];
    }
    for s in &scopes {
        lockerd::auth::Scope::parse(s)?;
    }
    let token_name = symbiont
        .as_ref()
        .map_or_else(|| client.to_owned(), |s| s.token_name());
    let token_path = blob_client::home()?
        .join("connections")
        .join(format!("{token_name}.json"));
    let saved = std::fs::read(&token_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let token = if let Some(saved) = saved.filter(|s| s["scopes"] == json!(scopes)) {
        if let Some(token) = saved["token"].as_str() {
            if blob_client::Client::connect(token, false).await.is_ok() {
                Some(token.to_owned())
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let token = match token {
        Some(t) => t,
        None => {
            let _ = blob_client::call("token.revoke", json!({"name":token_name})).await;
            let t = blob_client::call("token.create", json!({"name":token_name,"scopes":scopes}))
                .await?;
            let token = t["token"].as_str().ok_or_else(Error::internal)?.to_owned();
            lockerd::config::private_write(
                &token_path,
                &serde_json::to_vec(&json!({"token":token,"scopes":scopes}))
                    .map_err(|_| Error::internal())?,
            )?;
            token
        }
    };
    let executable = std::env::current_exe().map_err(|_| Error::internal())?;
    if let Some(config) = symbiont {
        return config.write(Some(&token_path), None);
    }
    let mut env = json!({"BLOB_TOKEN":token});
    if let Some(p) = &home {
        env["BLOB_HOME"] = json!(p);
    }
    if let Some(config) = opencode {
        return config.write(&executable, env);
    }
    let mut server = json!({"command":executable,"args":["mcp"],"env":env});
    if client == "pi" {
        // Expose the five handoff tools directly instead of requiring codemode.
        server["exposure"] = json!("direct");
    }
    if client == "print" {
        return Ok(json!({"mcpServers":{"blob":server}}));
    }
    let user_home = directories::BaseDirs::new()
        .ok_or_else(Error::internal)?
        .home_dir()
        .to_owned();
    let path = if let Some(path) = config_file {
        path.to_owned()
    } else {
        match client {
            "claude-code" => std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| user_home.clone())
                .join(".claude.json"),
            "codex" => std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| user_home.join(".codex"))
                .join("config.toml"),
            "cursor" => user_home.join(".cursor/mcp.json"),
            "pi" => pi_config_dir()?.join("mcp.json"),
            "antigravity" => user_home.join(".gemini/config/mcp_config.json"),
            "claude-desktop" => {
                if cfg!(windows) {
                    directories::BaseDirs::new()
                        .ok_or_else(Error::internal)?
                        .config_dir()
                        .join("Claude/claude_desktop_config.json")
                } else if cfg!(target_os = "macos") {
                    user_home.join("Library/Application Support/Claude/claude_desktop_config.json")
                } else {
                    std::env::var_os("XDG_CONFIG_HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| user_home.join(".config"))
                        .join("Claude/claude_desktop_config.json")
                }
            }
            _ => return Err(Error::invalid("Unknown client")),
        }
    };
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let updated = if client == "codex" {
        let mut config = if old.is_empty() {
            toml::Value::Table(Default::default())
        } else {
            toml::from_str::<toml::Value>(&old)
                .map_err(|_| Error::invalid("Cannot parse existing Codex config"))?
        };
        let table = config
            .as_table_mut()
            .ok_or_else(|| Error::invalid("Invalid Codex config"))?;
        let servers = table
            .entry("mcp_servers")
            .or_insert_with(|| toml::Value::Table(Default::default()))
            .as_table_mut()
            .ok_or_else(|| Error::invalid("Invalid mcp_servers table"))?;
        let value: toml::Value = serde_json::from_value(server).map_err(|_| Error::internal())?;
        if servers.get("blob") == Some(&value) {
            return Ok(json!({"client":client,"configured":true,"changed":false,"path":path}));
        }
        servers.insert("blob".into(), value);
        toml::to_string_pretty(&config).map_err(|_| Error::internal())?
    } else {
        let mut config = if old.is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(&old)
                .map_err(|_| Error::invalid("Cannot parse client config"))?
        };
        if config["mcpServers"]["blob"] == server {
            return Ok(json!({"client":client,"configured":true,"changed":false,"path":path}));
        }
        let obj = config
            .as_object_mut()
            .ok_or_else(|| Error::invalid("Client config must be an object"))?;
        let servers = obj
            .entry("mcpServers")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| Error::invalid("mcpServers must be an object"))?;
        servers.insert("blob".into(), server);
        serde_json::to_string_pretty(&config).map_err(|_| Error::internal())?
    };
    let bak = backup(&path)?;
    lockerd::config::private_write(&path, updated.as_bytes())?;
    Ok(json!({"client":client,"configured":true,"changed":true,"path":path,"backup":bak}))
}
#[cfg(unix)]
fn plist_path(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| Error::invalid("LaunchAgent paths must be valid UTF-8"))?;
    if text.chars().any(|c| {
        matches!(c, '\u{fffe}' | '\u{ffff}') || (c < ' ' && !matches!(c, '\t' | '\n' | '\r'))
    }) {
        return Err(Error::invalid(
            "LaunchAgent path contains invalid XML characters",
        ));
    }
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\r', "&#13;"))
}

#[cfg(unix)]
fn launch_agent(user_home: &Path, executable: &Path) -> Result<(PathBuf, String)> {
    blob_client::socket()?;
    let home = blob_client::home()?;
    let mut label = String::from("com.blob.locker");
    let mut environment = String::new();
    if home != user_home.join(".blob") {
        // Use the same absolute spelling as the socket resolver, including
        // short aliases. Only the locker path belongs in the job environment.
        let digest = blob_crypto::hash(home.as_os_str().as_encoded_bytes());
        label.push_str(&format!(".{}", hex::encode(&digest[..16])));
        environment = format!(
            "<key>EnvironmentVariables</key><dict><key>BLOB_HOME</key><string>{}</string></dict>",
            plist_path(&home)?
        );
    }
    let path = user_home
        .join("Library/LaunchAgents")
        .join(format!("{label}.plist"));
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\
         <plist version=\"1.0\"><dict><key>Label</key><string>{label}</string>\
         <key>ProgramArguments</key><array><string>{}</string><string>daemon</string><string>run</string></array>\
         {environment}<key>RunAtLoad</key><true/></dict></plist>",
        plist_path(executable)?
    );
    Ok((path, content))
}

#[cfg(windows)]
pub fn install_daemon() -> Result<Value> {
    if std::env::var_os("BLOB_HOME").is_some() {
        return Err(Error::invalid(
            "Sign-in startup uses the default locker. Unset BLOB_HOME first.",
        ));
    }
    let binary = std::env::current_exe().map_err(|_| Error::internal())?;
    let command = format!("\"{}\" daemon run", binary.display());
    if command.encode_utf16().count() > 260 {
        return Err(Error::invalid("Sign-in command exceeds 260 characters"));
    }
    let reg = PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(Error::internal)?)
        .join("System32/reg.exe");
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let result = std::process::Command::new(reg)
        .args([
            "add",
            key,
            "/v",
            "BlobLocker",
            "/t",
            "REG_SZ",
            "/d",
            &command,
            "/f",
        ])
        .output()
        .map_err(|_| Error::internal())?;
    if !result.status.success() {
        return Err(Error::invalid("Could not register sign-in startup"));
    }
    Ok(json!({"installed":key,"value":"BlobLocker"}))
}
#[cfg(unix)]
pub fn install_daemon() -> Result<Value> {
    let base = directories::BaseDirs::new().ok_or_else(Error::internal)?;
    let executable = std::env::current_exe().map_err(|_| Error::internal())?;
    let (path, content) = if cfg!(target_os = "macos") {
        launch_agent(base.home_dir(), &executable)?
    } else {
        let binary = executable
            .display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%");
        (
            base.config_dir().join("systemd/user/blob-locker.service"),
            format!(
                "[Unit]\nDescription=blob.locker encrypted agent memory\n[Service]\nExecStart=\"{binary}\" daemon run\nRestart=on-failure\n[Install]\nWantedBy=default.target\n"
            ),
        )
    };
    let unchanged = cfg!(target_os = "macos")
        && std::fs::read(&path).is_ok_and(|old| old == content.as_bytes());
    let bak = if unchanged {
        None
    } else {
        let bak = backup(&path)?;
        lockerd::config::private_write(&path, content.as_bytes())?;
        bak
    };
    Ok(
        json!({"installed":path,"backup":bak,"next":if cfg!(target_os="macos"){ "Load the launch agent with launchctl bootstrap gui/$UID <path>" }else{ "systemctl --user daemon-reload && systemctl --user enable --now blob-locker" }}),
    )
}
