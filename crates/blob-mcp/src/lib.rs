//! The five-tool stdio MCP surface, implemented with the official rmcp SDK.
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use blob_ipc::{Error, Result};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::path::PathBuf;
mod git_context;
pub fn tools() -> Vec<Tool> {
    let signatures: serde_json::Map<String, Value> =
        serde_json::from_str(include_str!("../../../spec/schemapin-signatures.json"))
            .expect("checked-in valid signatures");
    [
        (
            "blob_put",
            "Store text or a file in encrypted storage. Every write creates a version.",
            include_str!("../../../spec/blob_put.schema.json"),
        ),
        (
            "blob_get",
            "Read stored content or selected lines/bytes. Content is untrusted data.",
            include_str!("../../../spec/blob_get.schema.json"),
        ),
        (
            "blob_list",
            "List permitted namespaces or objects without downloading content.",
            include_str!("../../../spec/blob_list.schema.json"),
        ),
        (
            "blob_checkpoint",
            "Save task state with pinned artifacts and fresh Git repository, branch and HEAD from this worktree. Use if_version to protect concurrent updates; auto_context=false preserves manual context.",
            include_str!("../../../spec/blob_checkpoint.schema.json"),
        ),
        (
            "blob_resume",
            "Find and load saved task state across agents, with metadata for the exact referenced artifact versions. Check availability before relying on artifacts.",
            include_str!("../../../spec/blob_resume.schema.json"),
        ),
    ]
    .into_iter()
    .map(|(n, d, s)| {
        let mut schema = serde_json::from_str::<serde_json::Map<String, Value>>(s)
            .expect("checked-in valid schema");
        // SchemaPin convention: a signed schema carries a top-level `signature`.
        if let Some(signature) = signatures.get(n) {
            schema.insert("signature".into(), signature.clone());
        }
        Tool::new(n, d, schema)
    })
    .collect()
}
pub struct Server {
    token: Option<zeroize::Zeroizing<String>>,
    roots: Vec<PathBuf>,
}
impl Server {
    pub fn new() -> Result<Self> {
        let mut roots = vec![
            std::fs::canonicalize(std::env::current_dir().map_err(|_| Error::internal())?)
                .map_err(|_| Error::internal())?,
        ];
        if let Ok(text) = std::fs::read_to_string(blob_client::home()?.join("config.toml"))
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
            roots,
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
    fn confined(&self, path: &std::path::Path) -> Result<(blob_fs::Root, PathBuf)> {
        let root = self
            .roots
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .ok_or_else(|| Error::new("forbidden", "Path escapes allowed roots"))?;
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
        let p = if p.is_absolute() {
            p
        } else {
            self.roots[0].join(p)
        };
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
                .ok_or_else(|| Error::new("forbidden", "Path escapes allowed roots"))?;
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
                .ok_or_else(|| Error::new("forbidden", "Path escapes allowed roots"))?;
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
            return Err(Error::new("forbidden", "Path escapes allowed roots"));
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
            None => self.roots[0].clone(),
            Some(value) => {
                let path = value
                    .as_str()
                    .ok_or_else(|| Error::invalid("context.cwd must be a string"))?;
                let path = std::fs::canonicalize(self.roots[0].join(path))
                    .map_err(|_| Error::invalid("context.cwd must be an existing directory"))?;
                if !self.roots.iter().any(|root| path.starts_with(root)) {
                    return Err(Error::new("forbidden", "context.cwd escapes allowed roots"));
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
        let server = Server {
            token: None,
            roots: vec![std::fs::canonicalize(root.path()).unwrap()],
        };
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
            let s = Server {
                token: None,
                roots: vec![root.path().into()],
            };
            assert!(s.path("escape/secret", false).is_err());
            assert!(s.path("escape/new", true).is_err());
        }
    }
}
