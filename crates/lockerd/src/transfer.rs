use crate::{State, service::string};
use blob_core::{ObjectRef, PutOptions};
use blob_ipc::{Error, Result};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
fn files(path: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let m = std::fs::symlink_metadata(path)
        .map_err(|_| Error::invalid("Import path is unavailable"))?;
    if blob_fs::is_link(&m) {
        return Ok(());
    }
    if m.is_file() {
        if path
            .extension()
            .is_some_and(|s| s == "md" || s == "markdown")
        {
            out.push(path.into());
        }
        return Ok(());
    }
    for e in std::fs::read_dir(path).map_err(|_| Error::internal())? {
        let e = e.map_err(|_| Error::internal())?;
        let name = e.file_name();
        let n = name.to_string_lossy();
        if n.starts_with('.') || n == "node_modules" {
            continue;
        }
        files(&e.path(), out)?;
    }
    Ok(())
}
fn frontmatter(bytes: &[u8]) -> Result<PutOptions> {
    let mut options = PutOptions::default();
    let Ok(s) = std::str::from_utf8(bytes) else {
        return Ok(options);
    };
    let Some(rest) = s
        .strip_prefix("---\n")
        .or_else(|| s.strip_prefix("---\r\n"))
    else {
        return Ok(options);
    };
    let Some(end) = rest.find("\n---") else {
        return Ok(options);
    };
    let value: yaml_serde::Value = yaml_serde::from_str(&rest[..end])
        .map_err(|_| Error::invalid("Invalid YAML front matter"))?;
    if let Some(map) = value.as_mapping() {
        for (k, v) in map {
            let Some(k) = k.as_str() else { continue };
            match k {
                "tags" => {
                    options.tags = if let Some(tags) = v.as_sequence() {
                        tags.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    } else {
                        v.as_str()
                            .unwrap_or("")
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    };
                }
                "ttl" | "expires" => options.ttl = v.as_str().map(str::to_owned),
                _ => {
                    let scalar = if let Some(s) = v.as_str() {
                        Some(s.into())
                    } else if v.is_number() || v.is_bool() {
                        Some(
                            yaml_serde::to_string(v)
                                .map_err(|_| Error::internal())?
                                .trim()
                                .into(),
                        )
                    } else {
                        None
                    };
                    if let Some(value) = scalar {
                        options.meta.insert(k.into(), value);
                    }
                }
            }
        }
    }
    Ok(options)
}
/// Export never follows existing symlinks, absolute names, or parent traversal.
fn safe_destination(root: &Path, relative: &str) -> Result<PathBuf> {
    let p = Path::new(relative);
    if blob_fs::validate_output(p).is_err() {
        return Err(Error::invalid("Object name cannot be safely exported"));
    }
    let mut out = root.to_owned();
    for c in p.components() {
        out.push(c);
        if std::fs::symlink_metadata(&out).is_ok_and(|m| blob_fs::is_link(&m)) {
            return Err(Error::invalid("Export destination contains a symlink"));
        }
    }
    Ok(out)
}
impl State {
    pub async fn import(&self, p: &Value) -> Result<Value> {
        let mut inputs = vec![];
        let ns = string(p, "namespace")?;
        blob_core::namespace_valid(ns)?;
        let path = PathBuf::from(string(p, "path")?);
        let root =
            std::fs::canonicalize(&path).map_err(|_| Error::invalid("Import path not found"))?;
        let mut paths = vec![];
        files(&root, &mut paths)?;
        for path in paths {
            let name = if root.is_file() {
                path.file_name()
                    .ok_or_else(Error::internal)?
                    .to_string_lossy()
                    .into_owned()
            } else {
                path.strip_prefix(&root)
                    .map_err(|_| Error::internal())?
                    .to_string_lossy()
                    .replace('\\', "/")
            };
            inputs.push((ns.to_owned(), name, path));
        }
        if let Some(preset) = p["preset"].as_str() {
            let cwd = PathBuf::from(
                p["cwd"]
                    .as_str()
                    .ok_or_else(|| Error::invalid("Preset requires caller working directory"))?,
            );
            let repo = cwd
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("project")
                .to_ascii_lowercase()
                .replace(
                    |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_',
                    "-",
                );
            match preset {
                "claude-code" => {
                    if let Some(home) = directories::BaseDirs::new() {
                        let path = home.home_dir().join(".claude/CLAUDE.md");
                        if path.is_file() {
                            inputs.push(("memory/preferences".into(), "CLAUDE.md".into(), path));
                        }
                    }
                    let path = cwd.join("CLAUDE.md");
                    if path.is_file() {
                        inputs.push((format!("projects/{repo}"), "CLAUDE.md".into(), path));
                    }
                }
                "agents-md" => {
                    let path = cwd.join("AGENTS.md");
                    if path.is_file() {
                        inputs.push((format!("projects/{repo}"), "AGENTS.md".into(), path));
                    }
                }
                _ => return Err(Error::invalid("Unknown import preset")),
            }
        }
        let mut imported = 0;
        let mut unchanged = 0;
        let mut tokens = 0;
        let mut seen = HashSet::new();
        for (ns, name, path) in inputs {
            if !seen.insert((ns.clone(), name.clone())) {
                continue;
            }
            let content =
                std::fs::read(path).map_err(|_| Error::invalid("Cannot read import file"))?;
            let mut options = frontmatter(&content)?;
            let r = ObjectRef::named(&ns, &name);
            match self.engine.stat(&r, true).await {
                Ok((_, head)) => {
                    if !head.current.meta.deleted
                        && head.current.meta.sha256 == blob_crypto::hash(&content)
                    {
                        unchanged += 1;
                        continue;
                    }
                    options.if_version = Some(head.current.version);
                }
                Err(e) if e.code == "not_found" => options.if_version = Some(0),
                Err(e) => return Err(e),
            }
            tokens += content.len().div_ceil(4);
            if !p["dry_run"].as_bool().unwrap_or(false) {
                self.engine
                    .put(&ns, &name, &content, options, "import")
                    .await?;
            }
            imported += 1;
        }
        Ok(
            json!({"imported":imported,"unchanged":unchanged,"skipped":0,"approx_tokens":tokens,"dry_run":p["dry_run"].as_bool().unwrap_or(false)}),
        )
    }
    pub async fn export(&self, p: &Value) -> Result<Value> {
        let root = PathBuf::from(string(p, "path")?);
        std::fs::create_dir_all(&root)
            .map_err(|_| Error::invalid("Cannot create export directory"))?;
        let root = std::fs::canonicalize(root).map_err(|_| Error::internal())?;
        let output = blob_fs::Root::open(&root)
            .map_err(|_| Error::invalid("Cannot open export directory"))?;
        let pattern = p["namespace"].as_str().unwrap_or("**");
        let scope = crate::auth::Scope::parse(&format!("{pattern}:r"))?;
        let mut plan = vec![];
        let mut destinations = HashSet::new();
        for ns in self
            .engine
            .namespaces()
            .await?
            .keys()
            .filter(|n| scope.allows(n, 'r'))
        {
            for (uri, h) in self.engine.list(ns, false).await? {
                let relative = format!("{ns}/{}", h.current.meta.name);
                let out = safe_destination(&root, &relative)?;
                let side = safe_destination(&root, &format!("{relative}.blobmeta.json"))?;
                if !destinations.insert(out.clone()) || !destinations.insert(side.clone()) {
                    return Err(Error::invalid(
                        "Export paths collide with metadata sidecars",
                    ));
                }
                plan.push((uri, out, side));
            }
        }
        let count = plan.len();
        for (uri, out, side) in plan {
            let object = self.engine.get(&ObjectRef::uri(&uri)?, false, None).await?;
            output
                .write_new(
                    out.strip_prefix(&root).map_err(|_| Error::internal())?,
                    &object.content,
                    true,
                )
                .map_err(|_| Error::invalid("Export requires new files and safe paths"))?;
            output
                .write_new(
                    side.strip_prefix(&root).map_err(|_| Error::internal())?,
                    &serde_json::to_vec_pretty(&object.entry).map_err(|_| Error::internal())?,
                    true,
                )
                .map_err(|_| Error::invalid("Export requires new files and safe paths"))?;
        }
        Ok(json!({"exported":count,"path":root,"plaintext":true}))
    }
}
