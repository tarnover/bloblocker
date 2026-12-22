//! The five-tool stdio MCP surface, implemented with the official rmcp SDK.
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use blob_ipc::{Error, Result};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
mod git_context;
pub fn tools() -> Vec<Tool> {
    blob_ipc::signed_tools()
        .into_iter()
        .map(|tool| serde_json::from_value(tool).expect("checked-in valid tool metadata"))
        .collect()
}
pub struct Server {
    token: Option<zeroize::Zeroizing<String>>,
    /// Base for relative paths and automatic checkpoint context.
    cwd: PathBuf,
    /// Directories that tools may read from and write to. Can be empty.
    roots: Vec<PathBuf>,
    /// The locker's own files, which no allowed root exposes.
    locker: Option<PathBuf>,
}
/// Whether the working directory may be an allowed root by itself. Some clients
/// start servers in `/` or the home directory, which would expose every file
/// the user can read. Such directories need an explicit `mcp.allowed_roots`.
fn project_directory(cwd: &Path, user_home: Option<&Path>) -> bool {
    cwd.parent().is_some() && user_home.is_none_or(|home| !home.starts_with(cwd))
}
impl Server {
    pub fn new() -> Result<Self> {
        let cwd = std::fs::canonicalize(std::env::current_dir().map_err(|_| Error::internal())?)
            .map_err(|_| Error::internal())?;
        let user_home = blob_client::user_home().and_then(|p| std::fs::canonicalize(p).ok());
        let mut roots = vec![];
        if project_directory(&cwd, user_home.as_deref()) {
            roots.push(cwd.clone());
        }
        let locker = blob_client::home()?;
        if let Ok(text) = std::fs::read_to_string(locker.join("config.toml"))
            && let Ok(config) = text.parse::<toml::Value>()
            && let Some(allowed) = config
                .get("mcp")
                .and_then(|v| v.get("allowed_roots"))
                .and_then(|v| v.as_array())
        {
            for p in allowed.iter().filter_map(|v| v.as_str()) {
                roots.push(
                    std::fs::canonicalize(p)
                        .map_err(|_| Error::invalid("Invalid MCP allowed root"))?,
                );
            }
        }
        Ok(Self {
            token: std::env::var("BLOB_TOKEN")
                .ok()
                .map(zeroize::Zeroizing::new),
            cwd,
            roots,
            locker: std::fs::canonicalize(locker).ok(),
        })
    }
    fn token(&self) -> Result<&str> {
        self.token
            .as_deref()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Error::new(
                    "forbidden",
                    "BLOB_TOKEN is required; run blob connect <client>",
                )
            })
    }
    fn outside_roots(&self) -> Error {
        Error::new(
            "forbidden",
            if self.roots.is_empty() {
                "No allowed roots: this server was started in the home or filesystem root directory. Start it in a project or add directories to mcp.allowed_roots in Blob's config.toml"
            } else {
                "Path escapes allowed roots"
            },
        )
    }
    fn confined(&self, path: &Path) -> Result<(blob_fs::Root, PathBuf)> {
        let root = self
            .roots
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .ok_or_else(|| self.outside_roots())?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| Error::internal())?
            .to_owned();
        let dir = blob_fs::Root::open(root)
            .map_err(|_| Error::new("forbidden", "Cannot open allowed root"))?;
        Ok((dir, relative))
    }
    fn path(&self, path: &str, write: bool) -> Result<PathBuf> {
        let p = PathBuf::from(path);
        let p = if p.is_absolute() { p } else { self.cwd.join(p) };
        if p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(Error::new(
                "forbidden",
                "Path must stay inside an allowed root",
            ));
        }
        let p = if write && !self.roots.iter().any(|root| p.starts_with(root)) {
            // Resolve aliases to the registered root (e.g. macOS /var), while
            // preserving every supplied suffix component for no-follow traversal.
            // Search from the outermost ancestor so a loop inside the root
            // cannot be mistaken for a new authorized root.
            let ancestors: Vec<_> = p.ancestors().collect();
            let (alias, root) = ancestors
                .into_iter()
                .rev()
                .find_map(|ancestor| {
                    let canonical = std::fs::canonicalize(ancestor).ok()?;
                    self.roots
                        .iter()
                        .find(|root| **root == canonical)
                        .map(|root| (ancestor, root))
                })
                .ok_or_else(|| self.outside_roots())?;
            root.join(p.strip_prefix(alias).map_err(|_| Error::internal())?)
        } else {
            p
        };
        if write {
            let root = self
                .roots
                .iter()
                .filter(|root| p.starts_with(root))
                .max_by_key(|root| root.components().count())
                .ok_or_else(|| self.outside_roots())?;
            blob_fs::validate_output(p.strip_prefix(root).map_err(|_| Error::internal())?)
                .map_err(|_| {
                    Error::new(
                        "forbidden",
                        "Hidden and special output paths are not allowed",
                    )
                })?;
        }
        let resolved = if write && !p.exists() {
            let parent = p
                .parent()
                .ok_or_else(|| Error::invalid("Invalid output path"))?;
            let canonical = std::fs::canonicalize(parent)
                .map_err(|_| Error::invalid("Output parent directory must exist"))?;
            canonical.join(
                p.file_name()
                    .ok_or_else(|| Error::invalid("Invalid output filename"))?,
            )
        } else {
            std::fs::canonicalize(&p).map_err(|_| Error::invalid("File not found"))?
        };
        if !self.roots.iter().any(|r| resolved.starts_with(r)) {
            return Err(self.outside_roots());
        }
        if self
            .locker
            .as_ref()
            .is_some_and(|locker| resolved.starts_with(locker))
        {
            return Err(Error::new(
                "forbidden",
                "The locker's own files are not available to tools",
            ));
        }
        if !write
            && !std::fs::metadata(&resolved)
                .map_err(|_| Error::invalid("Cannot read source"))?
                .is_file()
        {
            return Err(Error::invalid("Source must be a regular file"));
        }
        if write && std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(Error::new("forbidden", "Output must not be a symlink"));
        }
        // Preserve the root-relative suffix for writes so descriptor traversal
        // rejects symlinks below the resolved authorized root.
        Ok(if write { p } else { resolved })
    }
    async fn checkpoint_context(&self, p: &mut Value) -> Result<()> {
        let auto = p
            .as_object_mut()
            .ok_or_else(Error::internal)?
            .remove("auto_context")
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| Error::invalid("auto_context must be a boolean"))
            })
            .transpose()?
            .unwrap_or(true);
        if !auto {
            return Ok(());
        }
        let context = p
            .as_object_mut()
            .ok_or_else(Error::internal)?
            .entry("context")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| Error::invalid("context must be an object"))?;
        let cwd = match context.get("cwd") {
            None => self.cwd.clone(),
            Some(value) => {
                let path = value
                    .as_str()
                    .ok_or_else(|| Error::invalid("context.cwd must be a string"))?;
                let path = std::fs::canonicalize(self.cwd.join(path))
                    .map_err(|_| Error::invalid("context.cwd must be an existing directory"))?;
                if !self.roots.iter().any(|root| path.starts_with(root)) {
                    return Err(self.outside_roots());
                }
                if !path.is_dir() {
                    return Err(Error::invalid("context.cwd must be a directory"));
                }
                path
            }
        };
        git_context::refresh(context, &cwd).await;
        Ok(())
    }
    async fn execute(&self, name: &str, mut p: Value) -> Result<Value> {
        let method = match name {
            "blob_put" => "obj.put",
            "blob_get" => "obj.get",
            "blob_list" => "obj.list",
            "blob_checkpoint" => "ckpt.save",
            "blob_resume" => "ckpt.resume",
            _ => return Err(Error::invalid("Unknown tool")),
        };
        if !p.is_object() {
            return Err(Error::invalid("Tool arguments must be an object"));
        }
        let mut client = blob_client::Client::connect(self.token()?, true).await?;
        if name == "blob_checkpoint" {
            self.checkpoint_context(&mut p).await?;
        }
        if name == "blob_put" {
            let source = p["source"].as_str().map(str::to_owned);
            if source.is_some() == p.get("content").is_some() {
                return Err(Error::invalid("Give exactly one of content or source"));
            }
            if let Some(source) = source {
                let path = self.path(&source, false)?;
                use std::io::Read;
                let (root, relative) = self.confined(&path)?;
                let file = root
                    .read(&relative)
                    .map_err(|_| Error::new("forbidden", "Cannot safely read source"))?;
                let mut b = Vec::new();
                file.take(100 * 1024 * 1024 + 1)
                    .read_to_end(&mut b)
                    .map_err(|_| Error::invalid("Cannot read source"))?;
                if b.len() > 100 * 1024 * 1024 {
                    return Err(Error::new("too_large", "Source exceeds object size limit"));
                }
                p.as_object_mut()
                    .ok_or_else(Error::internal)?
                    .remove("source");
                p["content"] = json!(B64.encode(b));
                p["encoding"] = json!("base64");
            } else if p["content"].as_str().is_some_and(|s| s.len() > 1024 * 1024) {
                return Err(Error::new(
                    "too_large",
                    "Inline content exceeds 1 MiB; use source",
                ));
            }
        }
        let save = if name == "blob_get" {
            p["save_to"]
                .as_str()
                .map(|s| self.path(s, true))
                .transpose()?
        } else {
            None
        };
        if save.is_some() {
            p.as_object_mut()
                .ok_or_else(Error::internal)?
                .remove("save_to");
            p["encoding"] = json!("base64");
            p["max_tokens"] = json!(100 * 1024 * 1024 / 4);
        }
        let mut result = client.call(method, p).await?;
        if let Some(path) = save {
            let bytes = B64
                .decode(result["content"].as_str().ok_or_else(Error::internal)?)
                .map_err(|_| Error::integrity())?;
            let (root, relative) = self.confined(&path)?;
            root.write_new(&relative, &bytes, false).map_err(|_| {
                Error::new(
                    "forbidden",
                    "Output must be a new, non-hidden file inside an allowed root",
                )
            })?;
            result
                .as_object_mut()
                .ok_or_else(Error::internal)?
                .remove("content");
            result["saved_to"] = json!(path);
            result["saved_bytes"] = json!(bytes.len());
        }
        Ok(result)
    }
}
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "blob.locker",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(blob_ipc::INSTRUCTIONS)
    }
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<InitializeResult, ErrorData> {
        let result = match self.token() {
            Ok(token) => blob_client::Client::connect(token, true).await.map(|_| ()),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            return Err(ErrorData::invalid_request(
                e.to_string(),
                Some(json!({"error":e})),
            ));
        }
        context.peer.set_peer_info(request.clone());
        self.negotiate_initialize(&request)
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools()))
    }
    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools().into_iter().find(|t| t.name == name)
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        let p = Value::Object(request.arguments.unwrap_or_default());
        let r = match self.execute(&request.name, p).await {
            Ok(v) => CallToolResult::structured(v),
            Err(e) => CallToolResult::structured_error(json!({"error":e})),
        };
        Ok(r.into())
    }
}
pub async fn run() -> Result<()> {
    let server = Server::new()?
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|_| {
            Error::new(
                "forbidden",
                "MCP initialization failed; check BLOB_TOKEN and daemon",
            )
        })?;
    server.waiting().await.map_err(|_| Error::internal())?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn server(root: &Path) -> Server {
        Server {
            token: None,
            cwd: root.into(),
            roots: vec![root.into()],
            locker: None,
        }
    }
    #[test]
    fn broad_working_directories_are_not_allowed_roots() {
        let temp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(temp.path()).unwrap().join("user");
        let root = home.ancestors().last().unwrap();
        for broad in [root, home.parent().unwrap(), &home] {
            assert!(!project_directory(broad, Some(&home)), "{broad:?}");
        }
        assert!(!project_directory(root, None));
        assert!(project_directory(&home.join("project"), Some(&home)));
        assert!(project_directory(&root.join("workspace"), Some(&home)));
    }
    #[test]
    fn no_roots_refuses_files_and_explains_the_fix() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::write(cwd.join("secret"), "secret").unwrap();
        let s = Server {
            roots: vec![],
            ..server(&cwd)
        };
        for (path, write) in [("secret", false), ("new", true)] {
            for path in [PathBuf::from(path), cwd.join(path)] {
                let error = s.path(path.to_str().unwrap(), write).unwrap_err();
                assert_eq!(error.code, "forbidden");
                assert!(error.to_string().contains("mcp.allowed_roots"));
            }
        }
    }
    #[test]
    fn allowed_roots_never_expose_the_locker() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let locker = root.join("locker");
        std::fs::create_dir(&locker).unwrap();
        std::fs::write(locker.join("master.key"), "secret").unwrap();
        std::fs::write(root.join("notes"), "notes").unwrap();
        let s = Server {
            locker: Some(locker),
            ..server(&root)
        };
        assert!(s.path("notes", false).is_ok());
        assert_eq!(
            s.path("locker/master.key", false).unwrap_err().code,
            "forbidden"
        );
        assert_eq!(s.path("locker/new", true).unwrap_err().code, "forbidden");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("locker/master.key"), root.join("alias")).unwrap();
            assert_eq!(s.path("alias", false).unwrap_err().code, "forbidden");
        }
    }
    #[test]
    fn five_tools() {
        let tools = tools();
        assert_eq!(tools.len(), 5);
        assert_eq!(
            tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
            [
                "blob_put",
                "blob_get",
                "blob_list",
                "blob_checkpoint",
                "blob_resume"
            ]
        );
    }
    #[test]
    fn schemas_carry_schemapin_signatures_from_the_published_key() {
        use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
        use p256::pkcs8::DecodePublicKey;
        // ponytail: serde_json's compact output (keys sorted, preserve_order off) is the
        // SchemaPin canonical form for strings, integers and booleans. Non-integral
        // numbers would differ; switch to the schemapin crate if a schema gains one.
        assert_eq!(
            serde_json::to_string(&json!({"b": 1, "a": {"d": 1, "c": 2}})).unwrap(),
            r#"{"a":{"c":2,"d":1},"b":1}"#
        );
        let well_known: Value =
            serde_json::from_str(include_str!("../../../site/.well-known/schemapin.json")).unwrap();
        let key = VerifyingKey::from_public_key_pem(well_known["public_key_pem"].as_str().unwrap())
            .unwrap();
        for tool in tools() {
            let mut schema = (*tool.input_schema).clone();
            let signature = schema
                .remove("signature")
                .and_then(|s| s.as_str().map(String::from))
                .unwrap_or_else(|| panic!("{} schema is unsigned", tool.name));
            let signature = Signature::from_der(&B64.decode(signature).unwrap()).unwrap();
            let canonical = serde_json::to_string(&Value::Object(schema)).unwrap();
            assert!(
                key.verify(canonical.as_bytes(), &signature).is_ok(),
                "{} schema changed; re-sign with `cargo run -p blob-mcp --example sign_schemas`",
                tool.name
            );
        }
    }
    #[tokio::test]
    async fn checkpoint_context_is_optional_and_confined_to_allowed_roots() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let server = server(&std::fs::canonicalize(root.path()).unwrap());
        let mut manual = json!({"auto_context": false, "context": {"repo": "remote", "cwd": "/another/machine", "commit": "manual"}});
        server.checkpoint_context(&mut manual).await.unwrap();
        assert_eq!(manual["context"]["commit"], "manual");
        assert!(manual.get("auto_context").is_none());
        let mut escaped = json!({"context": {"cwd": outside.path()}});
        assert_eq!(
            server
                .checkpoint_context(&mut escaped)
                .await
                .unwrap_err()
                .code,
            "forbidden"
        );
        let mut invalid = json!({"auto_context": "false"});
        assert!(server.checkpoint_context(&mut invalid).await.is_err());
        let mut default = json!({});
        server.checkpoint_context(&mut default).await.unwrap();
        assert_eq!(default["context"]["cwd"], json!(server.roots[0]));
    }
    #[cfg(unix)]
    #[test]
    fn symlink_escape() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "secret").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
            let s = server(root.path());
            assert!(s.path("escape/secret", false).is_err());
            assert!(s.path("escape/new", true).is_err());
        }
    }
}
