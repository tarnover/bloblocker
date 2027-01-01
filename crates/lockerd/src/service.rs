use crate::{
    State,
    auth::{Identity, Scope},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use blob_core::{CHECKPOINT_TYPE, Object, ObjectRef, PutOptions};
use blob_ipc::{Error, Result};
use futures_util::{StreamExt, TryStreamExt, stream};
use serde_json::{Value, json};
pub fn string<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| Error::invalid(format!("{k} is required and must be a string")))
}
fn boolean(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}
fn number(v: &Value, k: &str, default: u64) -> Result<u64> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(default),
        Some(x) => x
            .as_u64()
            .ok_or_else(|| Error::invalid(format!("{k} must be a nonnegative integer"))),
    }
}
pub fn reference(v: &Value) -> Result<ObjectRef> {
    let mut r = if let Some(uri) = v.get("uri") {
        if v.get("namespace").is_some() || v.get("name").is_some() {
            return Err(Error::invalid("Use URI or namespace + name"));
        }
        ObjectRef::uri(uri.as_str().ok_or_else(|| Error::invalid("Invalid URI"))?)?
    } else {
        ObjectRef::named(string(v, "namespace")?, string(v, "name")?)
    };
    if let Some(version) = v.get("version") {
        let version = version
            .as_u64()
            .filter(|v| *v > 0)
            .ok_or_else(|| Error::invalid("Version must be positive"))?;
        if r.version.is_some_and(|v| v != version) {
            return Err(Error::invalid("Conflicting versions"));
        }
        r.version = Some(version)
    }
    Ok(r)
}
pub fn put_result(o: &Object) -> Value {
    json!({"uri":o.uri,"id":o.uri.rsplit('/').next(),"version":o.entry.version,"size":o.entry.meta.plaintext_len,"approx_tokens":o.entry.meta.approx_tokens,"encrypted":true,"created_at":o.entry.meta.created_at,"expires_at":o.entry.meta.expires_at})
}
/// Largest checkpoint document. Readers load it whole into an agent's context.
const MAX_CHECKPOINT: usize = 256 * 1024;
/// Longest text field of one checkpoint in a listing, in bytes.
const MAX_LISTED_TEXT: usize = 4096;
/// Cut text that older versions stored without a limit, so that one object
/// cannot push a listing past the message limit.
fn shorten(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.into();
    }
    format!("{}…", &text[..text.floor_char_boundary(max)])
}
fn content_type(m: &blob_format::Meta) -> String {
    shorten(&m.content_type, blob_core::MAX_CONTENT_TYPE)
}
fn summary(uri: &str, h: &blob_format::Head) -> Value {
    entry_summary(uri, &h.current, h.versions.len())
}
fn entry_summary(uri: &str, e: &blob_format::Entry, versions: usize) -> Value {
    let m = &e.meta;
    json!({"uri":uri,"name":m.name,"version":e.version,"size":m.plaintext_len,"approx_tokens":m.approx_tokens,"content_type":content_type(m),"tags":m.tags,"updated_at":m.created_at,"written_by":m.written_by,"expires_at":m.expires_at,"deleted":m.deleted,"versions":versions,"sha256":hex::encode(m.sha256)})
}
fn pair(v: &Value, k: &str) -> Result<Option<(u64, u64)>> {
    v.get(k)
        .map(|a| {
            let a = a
                .as_array()
                .filter(|a| a.len() == 2)
                .ok_or_else(|| Error::invalid(format!("{k} must contain two integers")))?;
            let start = a[0]
                .as_u64()
                .ok_or_else(|| Error::invalid("Invalid range"))?;
            let end = a[1]
                .as_u64()
                .ok_or_else(|| Error::invalid("Invalid range"))?;
            if start > end {
                return Err(Error::invalid("Range start exceeds end"));
            }
            Ok((start, end))
        })
        .transpose()
}
impl State {
    pub async fn dispatch(&self, who: &Identity, method: &str, p: Value) -> Result<Value> {
        if matches!(
            method,
            "obj.put"
                | "obj.restore"
                | "obj.delete"
                | "ckpt.save"
                | "ns.config"
                | "admin.gc"
                | "admin.import"
        ) && !self.engine.catalogue_format()
        {
            return Err(Error::new(
                "migration_required",
                "Upgrade all clients, pause writers and run blob doctor --migrate-catalogues",
            ));
        }
        match method {
            // Runtime brokers receive the same signed contracts as the stdio server.
            // No filesystem access or administrator operation is exposed here.
            "mcp.tools" => Ok(json!({"tools":blob_ipc::signed_tools()})),
            "mcp.call" => {
                if who.admin {
                    return Err(Error::new(
                        "forbidden",
                        "Runtime brokers require a scoped client token",
                    ));
                }
                let name = string(&p, "name")?;
                let method = broker_method(name)?;
                let mut args = p
                    .get("arguments")
                    .filter(|v| v.is_object())
                    .cloned()
                    .ok_or_else(|| Error::invalid("Tool arguments must be an object"))?;
                if args.get("source").is_some() || args.get("save_to").is_some() {
                    return Err(Error::new(
                        "forbidden",
                        "The runtime broker accepts inline content only",
                    ));
                }
                if name == "blob_checkpoint" {
                    if args["auto_context"].as_bool() != Some(false) {
                        return Err(Error::invalid(
                            "Broker checkpoints require auto_context=false and explicit context",
                        ));
                    }
                    args.as_object_mut()
                        .ok_or_else(Error::internal)?
                        .remove("auto_context");
                }
                if name == "blob_put"
                    && args["content"]
                        .as_str()
                        .is_some_and(|s| s.len() > 1024 * 1024)
                {
                    return Err(Error::new("too_large", "Inline content exceeds 1 MiB"));
                }
                if name == "blob_get" && number(&args, "max_tokens", 8000)? > 32768 {
                    return Err(Error::new(
                        "too_large",
                        "Broker reads allow at most 32768 tokens; use ranges and follow next",
                    ));
                }
                Box::pin(self.dispatch(who, method, args)).await
            }
            "obj.put" => {
                let ns = string(&p, "namespace")?;
                who.require(ns, 'w')?;
                if p.get("source").is_some() {
                    return Err(Error::invalid("Source files are handled by the MCP client"));
                }
                if p["content_type"].as_str() == Some(CHECKPOINT_TYPE) {
                    return Err(Error::invalid(
                        "This content type is reserved; save checkpoints with blob_checkpoint",
                    ));
                }
                let text = string(&p, "content")?;
                let bytes = match p["encoding"].as_str().unwrap_or("utf8") {
                    "utf8" => text.as_bytes().to_vec(),
                    "base64" => B64
                        .decode(text)
                        .map_err(|_| Error::invalid("Invalid base64"))?,
                    _ => return Err(Error::invalid("Unknown encoding")),
                };
                let options: PutOptions = serde_json::from_value(p.clone())
                    .map_err(|_| Error::invalid("Invalid put options"))?;
                Ok(put_result(
                    &self
                        .engine
                        .put(ns, string(&p, "name")?, &bytes, options, &who.name)
                        .await?,
                ))
            }
            "obj.get" => self.get(who, &p).await,
            "obj.list" | "ns.list" => self.list(who, &p).await,
            "obj.stat" | "obj.versions" => {
                let r = reference(&p)?;
                who.require(&r.namespace, 'r')?;
                let (uri, mut h) = self
                    .engine
                    .stat(
                        &r,
                        boolean(&p, "include_deleted") || method == "obj.versions",
                    )
                    .await?;
                if method == "obj.stat" {
                    Ok(summary(&uri, &h))
                } else {
                    for entry in &mut h.versions {
                        entry.meta.content_type = content_type(&entry.meta);
                    }
                    Ok(json!({"uri":uri,"versions":h.versions,"trust":"untrusted_data"}))
                }
            }
            "obj.restore" => {
                let r = reference(&p)?;
                who.require(&r.namespace, 'w')?;
                Ok(put_result(
                    &self
                        .engine
                        .restore(&r, number(&p, "version", 0)?, &who.name)
                        .await?,
                ))
            }
            "obj.delete" => {
                let r = reference(&p)?;
                who.require(&r.namespace, 'd')?;
                Ok(put_result(&self.engine.delete(&r, &who.name).await?))
            }
            "ckpt.save" => self.checkpoint(who, p).await,
            "ckpt.resume" => self.resume(who, &p).await,
            "ns.config" => {
                who.require_admin()?;
                let ns = string(&p, "namespace")?;
                let existing = self.engine.namespace_config(ns).await?.unwrap_or_default();
                let mut cfg = existing;
                if let Some(v) = p.get("default_ttl") {
                    cfg.default_ttl = if v.is_null() {
                        None
                    } else {
                        Some(
                            v.as_str()
                                .ok_or_else(|| Error::invalid("Invalid default TTL"))?
                                .into(),
                        )
                    };
                }
                if p.get("max_versions").is_some() {
                    cfg.max_versions = number(&p, "max_versions", 100)? as usize;
                }
                if p.get("max_object_size").is_some() {
                    cfg.max_object_size =
                        number(&p, "max_object_size", blob_format::MAX_SIZE as u64)? as usize;
                }
                if let Some(v) = p.get("append_only") {
                    cfg.append_only = v
                        .as_bool()
                        .ok_or_else(|| Error::invalid("append_only must be boolean"))?;
                }
                self.engine.configure(ns, cfg.clone()).await?;
                Ok(json!({"namespace":ns,"config":cfg}))
            }
            "token.create" => {
                who.require_admin()?;
                let scopes = p["scopes"]
                    .as_array()
                    .ok_or_else(|| Error::invalid("Scopes required"))?
                    .iter()
                    .map(|s| {
                        Scope::parse(
                            s.as_str()
                                .ok_or_else(|| Error::invalid("Scope must be a string"))?,
                        )
                    })
                    .collect::<Result<Vec<_>>>()?;
                let (token, identity) = self.tokens.create(
                    string(&p, "name")?,
                    scopes,
                    p["expires"].as_str(),
                    false,
                )?;
                Ok(
                    json!({"token":token,"name":identity.name,"id":identity.id,"scopes":identity.scopes}),
                )
            }
            "token.rotate_admin" => {
                who.require_admin()?;
                self.tokens
                    .rotate_admin(|token| crate::config::save_admin(&self.config, token))?;
                Ok(json!({"rotated":true}))
            }
            "token.list" => {
                who.require_admin()?;
                self.tokens.list()
            }
            "token.revoke" => {
                who.require_admin()?;
                self.tokens.revoke(string(&p, "name")?)?;
                Ok(json!({"revoked":true}))
            }
            "admin.status" => {
                who.require_admin()?;
                let mut objects = 0;
                let namespaces = self.engine.namespace_names().await?;
                for ns in namespaces.iter() {
                    objects += self.engine.list(ns, false).await?.len();
                }
                let info = self.engine.backend.describe();
                Ok(
                    json!({"locker_id":hex::encode(self.engine.locker_id),"backend":{"kind":info.kind,"root":info.root},"daemon":"running","objects":objects,"namespaces":namespaces.len(),"tokens":self.tokens.list()?["tokens"],"cleanup":*self.cleanup.lock().map_err(|_| Error::internal())?}),
                )
            }
            "admin.stop" => {
                who.require_admin()?;
                Ok(json!({"stopping":true}))
            }
            "admin.gc" => {
                who.require_admin()?;
                self.clean_up().await
            }
            "admin.audit" => {
                who.require_admin()?;
                // Keep the journal from being set aside halfway through the read.
                let _journal = self.journal.lock().map_err(|_| Error::internal())?;
                crate::activity::read(&blob_client::home()?, &p)
            }
            "admin.doctor" => {
                who.require_admin()?;
                if boolean(&p, "accept_storage_backup") {
                    self.engine.accept_storage_backup().await?;
                }
                if let Some(uri) = p["accept_rollback"].as_str() {
                    self.engine.accept_rollback(&ObjectRef::uri(uri)?).await?;
                }
                if boolean(&p, "backend_probe") {
                    let key = format!(
                        "probe/{}",
                        hex::encode(
                            blob_crypto::random::<16>(&mut blob_crypto::OsEntropy)
                                .map_err(|_| Error::internal())?
                        )
                    );
                    blob_backend::probe(self.engine.backend.as_ref(), &key)
                        .await
                        .map_err(|_| {
                            Error::new(
                                "backend_unavailable",
                                "Backend does not enforce conditional writes",
                            )
                        })?;
                }
                let migrated = self
                    .engine
                    .migrate_namespace_keys(boolean(&p, "migrate_namespace_keys"))
                    .await?;
                if boolean(&p, "migrate_catalogues") {
                    self.engine.migrate_catalogues().await?;
                }
                if let Some(encoded) = p["import_checkpoint"].as_str() {
                    let bytes = B64
                        .decode(encoded)
                        .map_err(|_| Error::invalid("Invalid checkpoint"))?;
                    self.engine.import_checkpoint(&bytes).await?;
                }
                if boolean(&p, "trust_storage") {
                    self.engine.trust_storage().await?;
                }
                let unauthenticated = self.engine.unauthenticated_namespaces().await?;
                let mut result = json!({"ok":unauthenticated.is_empty(),"authenticated_namespace_keys":migrated,"unauthenticated_namespaces":unauthenticated,"format_version":self.engine.storage_format().await?,"freshness_trusted":self.engine.storage_trusted()?,"suite":1,"daemon":"running","secret_storage":self.config.secret_mode,"cas_probe":boolean(&p,"backend_probe")});
                if boolean(&p, "export_checkpoint") {
                    result["checkpoint"] =
                        json!(B64.encode(self.engine.export_checkpoint().await?));
                }
                Ok(result)
            }
            "admin.import" => {
                who.require_admin()?;
                self.import(&p).await
            }
            "admin.export" => {
                who.require_admin()?;
                self.export(&p).await
            }
            _ => Err(Error::invalid("Unknown IPC method")),
        }
    }
    async fn get(&self, who: &Identity, p: &Value) -> Result<Value> {
        let r = reference(p)?;
        who.require(&r.namespace, 'r')?;
        let lines = pair(p, "lines")?;
        let bytes = pair(p, "bytes")?;
        if lines.is_some() && bytes.is_some() {
            return Err(Error::invalid("Use at most one of lines and bytes"));
        }
        let object = self
            .engine
            .get(&r, boolean(p, "include_deleted"), bytes.map(|(a, b)| a..b))
            .await?;
        let m = &object.entry.meta;
        let mut start = bytes.map_or(0, |b| b.0 as usize);
        let mut end = bytes.map_or(object.content.len(), |b| b.1 as usize);
        let mut content = object.content;
        if let Some((a, b)) = lines {
            if a == 0 {
                return Err(Error::invalid("Lines are 1-based"));
            }
            let s = std::str::from_utf8(&content)
                .map_err(|_| Error::invalid("Line ranges require UTF-8"))?;
            let chunks = s.split_inclusive('\n').collect::<Vec<_>>();
            if a as usize > chunks.len() + 1 {
                return Err(Error::invalid("Line range is outside object"));
            }
            start = chunks.iter().take(a as usize - 1).map(|s| s.len()).sum();
            end = chunks.iter().take(b as usize).map(|s| s.len()).sum();
            content = content[start..end].to_vec();
        }
        let encoding = p["encoding"].as_str().unwrap_or("utf8");
        if !["utf8", "base64"].contains(&encoding) {
            return Err(Error::invalid("Unknown encoding"));
        }
        if encoding == "utf8" && std::str::from_utf8(&content).is_err() {
            let mut e = Error::invalid("Content is not valid UTF-8");
            e.hint = Some("Use encoding: base64 or save_to.".into());
            return Err(e);
        }
        let max = number(p, "max_tokens", 8000)?;
        if max == 0 {
            return Err(Error::invalid("max_tokens must be positive"));
        }
        let budget = max.saturating_mul(4).min(blob_format::MAX_SIZE as u64) as usize;
        let truncated = content.len() > budget;
        let mut cut = content.len().min(budget);
        if truncated && encoding == "utf8" {
            let text = std::str::from_utf8(&content).map_err(|_| Error::internal())?;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            if let Some(i) = content[..cut].iter().rposition(|b| *b == b'\n') {
                cut = i + 1;
            }
        }
        let next = if truncated {
            if let Some((line, _)) = lines {
                let consumed = content[..cut].iter().filter(|c| **c == b'\n').count() as u64;
                if content[..cut].last() == Some(&b'\n') {
                    json!({"lines":[line+consumed,lines.map_or(0,|x|x.1)]})
                } else {
                    json!({"bytes":[start+cut,end]})
                }
            } else {
                json!({"bytes":[start+cut,end]})
            }
        } else {
            Value::Null
        };
        content.truncate(cut);
        let out = if encoding == "base64" {
            B64.encode(&content)
        } else {
            String::from_utf8(content).map_err(|_| Error::internal())?
        };
        Ok(
            json!({"uri":object.uri,"name":m.name,"version":object.entry.version,"content_type":content_type(m),"size":m.plaintext_len,"approx_tokens":m.approx_tokens,"tags":m.tags,"meta":m.meta,"written_by":m.written_by,"created_at":m.created_at,"expires_at":m.expires_at,"deleted":m.deleted,"range":{"bytes":[start,start+cut],"lines":lines.map(|(a,b)|vec![a,b])},"truncated":truncated,"next":next,"trust":"untrusted_data","encoding":encoding,"content":out}),
        )
    }
    async fn list(&self, who: &Identity, p: &Value) -> Result<Value> {
        let all = self.engine.namespace_names().await?;
        let Some(ns) = p["namespace"].as_str() else {
            let mut out = vec![];
            for name in all.iter().filter(|n| who.allows(n, 'r')) {
                let count = self.engine.list(name, false).await?.len();
                let access = ['r', 'w', 'd']
                    .into_iter()
                    .filter(|c| who.allows(name, *c))
                    .collect::<String>();
                out.push(json!({"namespace":name,"objects":count,"access":access}));
            }
            return Ok(json!({"namespaces":out,"trust":"untrusted_data"}));
        };
        blob_core::namespace_valid(ns)?;
        let names = all
            .iter()
            .filter(|n| {
                n.as_str() == ns || boolean(p, "recursive") && n.starts_with(&format!("{ns}/"))
            })
            .filter(|n| who.allows(n, 'r'))
            .collect::<Vec<_>>();
        if names.is_empty() {
            who.require(ns, 'r')?;
        }
        let tags: Vec<String> = match p.get("tags") {
            Some(v) => {
                serde_json::from_value(v.clone()).map_err(|_| Error::invalid("Invalid tags"))?
            }
            None => vec![],
        };
        let mut objects = vec![];
        for name in names {
            for (uri, h) in self
                .engine
                .list(name, boolean(p, "include_deleted"))
                .await?
            {
                if p["name_prefix"]
                    .as_str()
                    .is_some_and(|s| !h.current.meta.name.starts_with(s))
                    || !tags.iter().all(|t| h.current.meta.tags.contains(t))
                {
                    continue;
                }
                objects.push(summary(&uri, &h));
            }
        }
        objects.sort_by(|a, b| {
            b["updated_at"]
                .as_str()
                .cmp(&a["updated_at"].as_str())
                .then_with(|| a["uri"].as_str().cmp(&b["uri"].as_str()))
        });
        let offset = p["cursor"]
            .as_str()
            .map(|s| {
                s.parse::<usize>()
                    .map_err(|_| Error::invalid("Invalid cursor"))
            })
            .transpose()?
            .unwrap_or(0);
        let limit = number(p, "limit", 50)? as usize;
        if !(1..=200).contains(&limit) {
            return Err(Error::invalid("limit must be 1–200"));
        }
        let next = (offset.saturating_add(limit) < objects.len())
            .then(|| offset.saturating_add(limit).to_string());
        let objects = objects
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect::<Vec<_>>();
        Ok(json!({"namespace":ns,"objects":objects,"next_cursor":next,"trust":"untrusted_data"}))
    }
    async fn checkpoint(&self, who: &Identity, mut p: Value) -> Result<Value> {
        let input: blob_ipc::CheckpointInput = serde_json::from_value(p)
            .map_err(|_| Error::invalid("Invalid checkpoint field types"))?;
        p = serde_json::to_value(input).map_err(|_| Error::internal())?;

        let ns = p["namespace"].as_str().unwrap_or("checkpoints").to_owned();
        who.require(&ns, 'w')?;
        let task = string(&p, "task")?.to_owned();
        if task.len() > 128
            || task.is_empty()
            || !task.as_bytes()[0].is_ascii_lowercase() && !task.as_bytes()[0].is_ascii_digit()
            || task
                .bytes()
                .any(|c| !c.is_ascii_lowercase() && !c.is_ascii_digit() && !b"._-".contains(&c))
        {
            return Err(Error::invalid("Invalid checkpoint task ID"));
        }
        let status = string(&p, "status")?.to_owned();
        if !["not_started", "in_progress", "blocked", "done", "abandoned"]
            .contains(&status.as_str())
        {
            return Err(Error::invalid("Invalid checkpoint status"));
        }
        string(&p, "summary")?;
        string(&p, "next_action")?;
        let mut expiring = vec![];
        if let Some(artifacts) = p.get_mut("artifacts") {
            let artifacts = artifacts
                .as_array_mut()
                .ok_or_else(|| Error::invalid("artifacts must be an array"))?;
            // Authorize every reference before the batch performs any reads.
            let refs = artifacts
                .iter()
                .map(|artifact| {
                    let r = ObjectRef::uri(string(artifact, "uri")?)?;
                    who.require(&r.namespace, 'r')?;
                    Ok(r)
                })
                .collect::<Result<Vec<_>>>()?;
            let results = self.engine.stat_many(&refs, false).await?;
            for ((artifact, r), result) in artifacts.iter_mut().zip(&refs).zip(results) {
                match result {
                    Ok((canonical, head)) => {
                        let version = r.version.unwrap_or(head.current.version);
                        let uri = format!("{canonical}@{version}");
                        // Pins keep versions past the history limit, not past expiry.
                        let pinned = head.versions.iter().find(|e| e.version == version);
                        if let Some(at) = pinned.and_then(|e| e.meta.expires_at.as_ref()) {
                            expiring.push(json!({"uri":uri,"expires_at":at}));
                        }
                        artifact["uri"] = json!(uri);
                    }
                    Err(e) if e.code == "not_found" => {
                        let uri = string(artifact, "uri")?;
                        return Err(Error::invalid(format!("Artifact does not exist: {uri}")));
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        let if_version = p
            .get("if_version")
            .map(|v| {
                v.as_u64()
                    .ok_or_else(|| Error::invalid("Invalid if_version"))
            })
            .transpose()?;
        let map = p
            .as_object_mut()
            .ok_or_else(|| Error::invalid("Invalid checkpoint"))?;
        for key in ["if_version", "namespace"] {
            map.remove(key);
        }
        map.insert("schema".into(), json!("blob.checkpoint/v1"));
        map.insert("written_by".into(), json!(who.name));
        map.insert("created_at".into(), json!(blob_core::now()));
        let bytes = serde_json::to_vec_pretty(&p).map_err(|_| Error::internal())?;
        if bytes.len() > MAX_CHECKPOINT {
            return Err(Error::new(
                "too_large",
                "Checkpoint exceeds 256 KiB; save details with blob_put and list them as artifacts",
            ));
        }
        let o = self
            .engine
            .put(
                &ns,
                &task,
                &bytes,
                PutOptions {
                    content_type: Some(CHECKPOINT_TYPE.into()),
                    tags: vec!["checkpoint".into(), format!("status:{status}")],
                    if_version,
                    ..Default::default()
                },
                &who.name,
            )
            .await?;
        let mut result = json!({"uri":o.uri,"task":task,"version":o.entry.version,"created_at":o.entry.meta.created_at});
        if !expiring.is_empty() {
            result["expiring_artifacts"] = json!(expiring);
        }
        Ok(result)
    }
    async fn resume(&self, who: &Identity, p: &Value) -> Result<Value> {
        if let Some(task) = p["task"].as_str() {
            let ns = p["namespace"].as_str().unwrap_or("checkpoints");
            who.require(ns, 'r')?;
            let mut r = ObjectRef::named(ns, task);
            r.version = p["version"].as_u64();
            let (object, head) = self.engine.get_with_head(&r, false, None).await?;
            if object.entry.meta.content_type != CHECKPOINT_TYPE {
                return Err(Error::invalid("Object is not a checkpoint"));
            }
            // Older versions let any namespace writer store this content type
            // with `blob_put`, so the document itself is not trustworthy.
            let mut checkpoint: Value = serde_json::from_slice(&object.content)
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| Error::invalid("Object is not a readable checkpoint"))?;
            // Report the authenticated writer, never one claimed by the document.
            checkpoint["written_by"] = json!(object.entry.meta.written_by);
            let history=head.versions.iter().map(|e|json!({"version":e.version,"written_by":e.meta.written_by,"created_at":e.meta.created_at,"status":e.meta.tags.iter().find_map(|s|s.strip_prefix("status:"))})).collect::<Vec<_>>();
            let mut artifacts = vec![];
            if let Some(aa) = checkpoint["artifacts"].as_array() {
                let refs = aa
                    .iter()
                    .map(|a| ObjectRef::uri(string(a, "uri")?))
                    .collect::<Result<Vec<_>>>()?;
                let accessible = refs
                    .iter()
                    .filter(|r| who.allows(&r.namespace, 'r'))
                    .cloned()
                    .collect::<Vec<_>>();
                let mut results = self.engine.stat_many(&accessible, false).await?.into_iter();
                for (a, r) in aa.iter().zip(&refs) {
                    let uri = string(a, "uri")?;
                    if !who.allows(&r.namespace, 'r') {
                        artifacts.push(json!({"uri":uri,"exists":false,"accessible":false}));
                        continue;
                    }
                    match results.next().ok_or_else(Error::internal)? {
                        Ok((uri, h)) => {
                            let entry = if let Some(version) = r.version {
                                h.versions
                                    .iter()
                                    .find(|e| e.version == version)
                                    .ok_or_else(Error::integrity)?
                            } else {
                                &h.current
                            };
                            let pinned = format!("{uri}@{}", entry.version);
                            let mut v = entry_summary(&pinned, entry, h.versions.len());
                            v["exists"] = json!(true);
                            artifacts.push(v);
                        }
                        Err(e) if e.code == "not_found" => {
                            artifacts.push(json!({"uri":uri,"exists":false}))
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            return Ok(
                json!({"uri":object.uri,"trust":"untrusted_data","checkpoint":checkpoint,"version":object.entry.version,"written_by":object.entry.meta.written_by,"history":history,"artifacts":artifacts}),
            );
        }
        let limit = number(p, "limit", 10)? as usize;
        if !(1..=50).contains(&limit) {
            return Err(Error::invalid("limit must be 1–50"));
        }
        let mut candidates = vec![];
        let namespaces = self.engine.namespace_names().await?;
        let names = namespaces
            .iter()
            .filter(|n| {
                who.allows(n, 'r') && p["namespace"].as_str().is_none_or(|f| n.as_str() == f)
            })
            .cloned()
            .collect::<Vec<_>>();
        let engine = &self.engine;
        let listings = stream::iter(names)
            .map(|ns| async move { engine.list(&ns, false).await })
            .buffered(8)
            .try_collect::<Vec<_>>()
            .await?;
        for listing in listings {
            for (uri, h) in listing {
                if h.current.meta.content_type == CHECKPOINT_TYPE
                    && (boolean(p, "include_done")
                        || !h.current.meta.tags.contains(&"status:done".into()))
                {
                    candidates.push((uri, h.current));
                }
            }
        }
        candidates.sort_by(|a, b| b.1.meta.created_at.cmp(&a.1.meta.created_at));
        let mut out = vec![];
        let mut unreadable = vec![];
        let mut truncated = false;
        for (uri, e) in candidates {
            let o = match self.engine.get(&ObjectRef::uri(&uri)?, false, None).await {
                Ok(o) => o,
                // Deleted or expired since the listing.
                Err(e) if e.code == "not_found" => continue,
                Err(e) => return Err(e),
            };
            // Older versions let any namespace writer store this content type.
            // One bad document must not hide everyone else's checkpoints.
            let Some(d) = readable_checkpoint(&o) else {
                if unreadable.len() < 10 {
                    unreadable.push(json!({"uri":uri,"name":e.meta.name,"version":e.version,"written_by":e.meta.written_by}));
                }
                continue;
            };
            if out.len() == limit {
                truncated = true;
                break;
            }
            let text = |k: &str| d[k].as_str().map(|s| shorten(s, MAX_LISTED_TEXT));
            out.push(json!({"task":d["task"],"title":text("title"),"status":text("status"),"summary":text("summary"),"next_action":text("next_action"),"updated_at":e.meta.created_at,"written_by":e.meta.written_by,"version":e.version,"uri":uri}));
        }
        let mut result = json!({"checkpoints":out,"truncated":truncated,"trust":"untrusted_data"});
        if !unreadable.is_empty() {
            result["unreadable"] = json!(unreadable);
        }
        Ok(result)
    }
}
/// The document, if it has the fields every saved checkpoint has and names the
/// task that `blob_resume` would load it by.
fn readable_checkpoint(o: &Object) -> Option<Value> {
    let d: Value = serde_json::from_slice(&o.content).ok()?;
    let text = |k: &str| d[k].as_str();
    let valid = text("task") == Some(o.entry.meta.name.as_str())
        && ["status", "summary", "next_action"]
            .iter()
            .all(|k| text(k).is_some());
    valid.then_some(d)
}
pub(crate) fn broker_method(name: &str) -> Result<&'static str> {
    match name {
        "blob_put" => Ok("obj.put"),
        "blob_get" => Ok("obj.get"),
        "blob_list" => Ok("obj.list"),
        "blob_checkpoint" => Ok("ckpt.save"),
        "blob_resume" => Ok("ckpt.resume"),
        _ => Err(Error::invalid("Unknown broker tool")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_TOKEN_SESSIONS, Session, auth::Tokens, config};
    use std::{path::Path, sync::Arc};

    async fn state() -> Arc<State> {
        let memory = Path::new(":memory:");
        let backend = Arc::new(blob_backend::Memory::default());
        let engine = blob_core::Engine::init(backend, &[7; 32], memory)
            .await
            .unwrap();
        let config = config::Config {
            locker_id: String::new(),
            backend: config::BackendConfig::local("unused".into()),
            secret_mode: String::new(),
            mcp: Default::default(),
        };
        Arc::new(State::new(engine, Tokens::open(memory).unwrap(), config))
    }
    fn agent(s: &State, name: &str) -> Identity {
        let scopes = ["projects/**:rw", "checkpoints:rw"].map(|x| Scope::parse(x).unwrap());
        s.tokens.create(name, scopes.into(), None, false).unwrap().1
    }
    fn checkpoint(task: &str, summary: &str) -> Value {
        json!({"task":task,"status":"in_progress","summary":summary,"next_action":"n"})
    }
    /// Store a document the way older versions allowed.
    async fn old_checkpoint(s: &State, name: &str, document: &Value) -> Object {
        let options = PutOptions {
            content_type: Some(CHECKPOINT_TYPE.into()),
            ..Default::default()
        };
        let bytes = serde_json::to_vec(document).unwrap();
        s.engine
            .put("checkpoints", name, &bytes, options, "mallory")
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn only_checkpoint_tools_store_checkpoints() {
        let s = state().await;
        let who = agent(&s, "a");
        let put = json!({"namespace":"checkpoints","name":"t","content":"{}","content_type":CHECKPOINT_TYPE});
        let error = s.dispatch(&who, "obj.put", put.clone()).await.unwrap_err();
        assert_eq!(error.code, "invalid_argument");
        let call = json!({"name":"blob_put","arguments":put});
        let error = s.dispatch(&who, "mcp.call", call).await.unwrap_err();
        assert_eq!(error.code, "invalid_argument");
        s.dispatch(&who, "ckpt.save", checkpoint("t", "s"))
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn oversized_metadata_is_rejected() {
        let s = state().await;
        let who = agent(&s, "a");
        for (content_type, accepted) in [
            ("t".repeat(255), true),
            ("t".repeat(256), false),
            ("a\nb".into(), false),
            (String::new(), false),
        ] {
            let put = json!({"namespace":"projects/p","name":"x","content":"x","content_type":content_type});
            assert_eq!(s.dispatch(&who, "obj.put", put).await.is_ok(), accepted);
        }
        let large = checkpoint("t", &"s".repeat(MAX_CHECKPOINT));
        let error = s.dispatch(&who, "ckpt.save", large).await.unwrap_err();
        assert_eq!(error.code, "too_large");
    }
    #[tokio::test]
    async fn older_documents_stay_readable_but_cannot_flood_or_impersonate() {
        let s = state().await;
        let who = agent(&s, "a");
        let uri = s
            .dispatch(
                &who,
                "obj.put",
                json!({"namespace":"projects/p","name":"x","content":"x"}),
            )
            .await
            .unwrap()["uri"]
            .clone();
        let mut document = checkpoint("old", &"é".repeat(MAX_CHECKPOINT));
        document["written_by"] = json!("admin");
        document["artifacts"] = json!([{"uri":uri}]);
        old_checkpoint(&s, "old", &document).await;
        let broken = old_checkpoint(&s, "broken", &json!("not a checkpoint")).await;

        let listing = s.dispatch(&who, "ckpt.resume", json!({})).await.unwrap();
        let listed = &listing["checkpoints"][0];
        assert_eq!(listed["task"], "old");
        assert_eq!(listed["title"], Value::Null);
        assert!(listed["summary"].as_str().unwrap().len() <= MAX_LISTED_TEXT + 3);
        assert_eq!(
            listing["unreadable"][0]["uri"],
            broken.uri.split('@').next().unwrap()
        );

        let resumed = s
            .dispatch(&who, "ckpt.resume", json!({"task":"old"}))
            .await
            .unwrap();
        assert_eq!(resumed["checkpoint"]["written_by"], "mallory");
        assert_eq!(resumed["checkpoint"]["summary"], document["summary"]);
        // An unversioned reference resolves to the current version.
        assert_eq!(resumed["checkpoint"]["artifacts"][0]["uri"], uri);
        assert_eq!(resumed["artifacts"][0]["version"], 1);
        let error = s
            .dispatch(&who, "ckpt.resume", json!({"task":"broken"}))
            .await
            .unwrap_err();
        assert_eq!(error.code, "invalid_argument");
    }
    #[tokio::test]
    async fn listings_say_when_checkpoints_are_left_out() {
        let s = state().await;
        let who = agent(&s, "a");
        for task in ["one", "two"] {
            let document = checkpoint(task, "s");
            s.dispatch(&who, "ckpt.save", document).await.unwrap();
        }
        for (limit, listed, truncated) in [(1, 1, true), (2, 2, false)] {
            let p = json!({"limit":limit});
            let listing = s.dispatch(&who, "ckpt.resume", p).await.unwrap();
            assert_eq!(listing["checkpoints"].as_array().unwrap().len(), listed);
            assert_eq!(listing["truncated"], truncated);
        }
    }
    #[tokio::test]
    async fn saving_a_checkpoint_reports_evidence_that_will_expire() {
        let s = state().await;
        let who = agent(&s, "a");
        let mut uris = vec![];
        for (name, ttl) in [("kept", None), ("short", Some("1h"))] {
            let mut put = json!({"namespace":"projects/p","name":name,"content":"x"});
            if let Some(ttl) = ttl {
                put["ttl"] = json!(ttl);
            }
            uris.push(s.dispatch(&who, "obj.put", put).await.unwrap()["uri"].clone());
        }
        let mut document = checkpoint("t", "s");
        document["artifacts"] = json!([{"uri":uris[0]}]);
        let saved = s.dispatch(&who, "ckpt.save", document.clone()).await;
        assert!(saved.unwrap().get("expiring_artifacts").is_none());
        document["artifacts"] = json!([{"uri":uris[0]},{"uri":uris[1]}]);
        let saved = s.dispatch(&who, "ckpt.save", document).await.unwrap();
        let expiring = saved["expiring_artifacts"].as_array().unwrap();
        assert_eq!(expiring.len(), 1);
        let uri = uris[1].as_str().unwrap().split('@').next().unwrap();
        assert_eq!(expiring[0]["uri"], format!("{uri}@1"));
        assert!(expiring[0]["expires_at"].is_string());
    }
    #[tokio::test]
    async fn one_token_cannot_take_every_connection() {
        let s = state().await;
        let (a, b) = (agent(&s, "a"), agent(&s, "b"));
        let mut open = (0..MAX_TOKEN_SESSIONS)
            .map(|_| Session::open(&s, &a.id).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(Session::open(&s, &a.id).err().unwrap().code, "busy");
        assert!(Session::open(&s, &b.id).is_ok());
        open.pop();
        assert!(Session::open(&s, &a.id).is_ok());
        drop(open);
        assert!(s.sessions.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn status_reports_the_latest_cleanup() {
        let s = state().await;
        let admin = s.tokens.create("admin", vec![], None, true).unwrap().1;
        let status = s.dispatch(&admin, "admin.status", json!({})).await.unwrap();
        assert_eq!(status["cleanup"], Value::Null);
        s.dispatch(&admin, "admin.gc", json!({})).await.unwrap();
        let status = s.dispatch(&admin, "admin.status", json!({})).await.unwrap();
        assert_eq!(status["cleanup"]["ok"], true);
        assert!(status["cleanup"]["finished_at"].is_string());
    }
}
