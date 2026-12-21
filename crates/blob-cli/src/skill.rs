use blob_ipc::{Error, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const CONTENT: &str = include_str!("../../../skills/blob/SKILL.md");

pub fn destination(
    client: &str,
    config_file: Option<&Path>,
    skill_dir: Option<&Path>,
) -> Result<PathBuf> {
    if ![
        "claude-code",
        "codex",
        "opencode",
        "cursor",
        "pi",
        "antigravity",
    ]
    .contains(&client)
    {
        return Err(Error::invalid(
            "--skill supports claude-code, codex, opencode, cursor, pi and antigravity; other clients can use skills/blob/SKILL.md manually",
        ));
    }
    let root = if let Some(path) = skill_dir {
        path.to_owned()
    } else {
        if config_file.is_some() {
            return Err(Error::invalid(
                "Use --skill-dir with --config-file to choose an explicit skills directory",
            ));
        }
        let home = directories::BaseDirs::new()
            .ok_or_else(Error::internal)?
            .home_dir()
            .to_owned();
        match client {
            "claude-code" => std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"))
                .join("skills"),
            "opencode" => crate::opencode::config_dir()?.join("skills"),
            "cursor" => home.join(".cursor/skills"),
            "pi" => crate::connect::pi_config_dir()?.join("skills"),
            "antigravity" => home.join(".gemini/config/skills"),
            _ => home.join(".agents/skills"),
        }
    };
    std::path::absolute(root.join("blob/SKILL.md"))
        .map_err(|_| Error::invalid("Invalid skill directory"))
}

pub fn install(path: &Path) -> Result<Value> {
    let previous = match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(Error::invalid("Cannot read existing Blob skill")),
    };
    if previous.as_deref() == Some(CONTENT.as_bytes()) {
        return Ok(json!({"installed":true,"changed":false,"path":path}));
    }
    let backup = crate::connect::backup(path)?;
    lockerd::config::private_write(path, CONTENT.as_bytes())?;
    Ok(json!({"installed":true,"changed":true,"path":path,"backup":backup}))
}
