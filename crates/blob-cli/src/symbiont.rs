use blob_ipc::{Error, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub struct Config {
    path: PathBuf,
    document: toml::Value,
    old: String,
    tools: Vec<(PathBuf, String)>,
}

fn read_optional(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(_) => Err(Error::invalid("Cannot read Symbiont configuration")),
    }
}

impl Config {
    pub fn token_name(&self) -> String {
        let id = blob_crypto::hash(self.path.as_os_str().as_encoded_bytes());
        format!("symbiont-{}", hex::encode(&id[..16]))
    }

    pub fn load(path: Option<&Path>) -> Result<Self> {
        let path = std::path::absolute(path.unwrap_or_else(|| Path::new("mcp-config.toml")))
            .map_err(|_| Error::invalid("Invalid Symbiont project path"))?;
        let old = read_optional(&path)?;
        let mut document: toml::Value = if old.is_empty() {
            toml::Value::Table(Default::default())
        } else {
            toml::from_str(&old).map_err(|_| Error::invalid("Cannot parse Symbiont config"))?
        };
        document
            .as_table_mut()
            .ok_or_else(|| Error::invalid("Expected a TOML table"))?
            .entry("servers")
            .or_insert_with(|| toml::Value::Table(Default::default()))
            .as_table()
            .ok_or_else(|| Error::invalid("Invalid Symbiont servers table"))?;
        let directory = path.parent().ok_or_else(Error::internal)?.join("tools");
        let mut tools = Vec::new();
        for tool in blob_ipc::signed_tools() {
            let name = tool["name"].as_str().ok_or_else(Error::internal)?;
            let destination = directory.join(format!("{name}.clad.toml"));
            let existing = read_optional(&destination)?;
            if existing.is_empty() && destination.exists() {
                return Err(Error::invalid("Existing Blob ToolClad manifest is empty"));
            }
            if !existing.is_empty() {
                // Existing contracts may narrow authority: never replace them.
                toml::from_str::<toml::Value>(&existing)
                    .map_err(|_| Error::invalid("Cannot parse existing Blob ToolClad manifest"))?;
                continue;
            }
            let schema = &tool["inputSchema"];
            let mut args = serde_json::Map::new();
            for (key, property) in schema["properties"]
                .as_object()
                .ok_or_else(Error::internal)?
            {
                if ["source", "save_to"].contains(&key.as_str()) {
                    continue;
                }
                let required = schema["required"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == key))
                    || (name == "blob_put" && key == "content");
                let kind = property["type"].as_str().unwrap_or("string");
                let mut arg = json!({"type":if kind == "string" { "literal_text" } else { kind },
                    "required":required,"description":property["description"].as_str().unwrap_or(key),"allow_leading_dash":true});
                if let Some(min) = property.get("minimum") {
                    arg["min"] = min.clone();
                }
                if let Some(max) = property.get("maximum") {
                    arg["max"] = max.clone();
                }
                if let Some(values) = property.get("enum") {
                    arg["type"] = json!("enum");
                    arg["allowed"] = values.clone();
                }
                if key == "auto_context" {
                    arg["default"] = json!(false);
                }
                args.insert(key.clone(), arg);
            }
            let manifest = json!({
                "tool":{"name":name,"version":env!("CARGO_PKG_VERSION"),"description":tool["description"],"timeout_seconds":30,"risk_tier":"medium"},
                "mcp":{"server":"blob","tool":name},"args":args,
                "output":{"format":"json"}
            });
            let value: toml::Value =
                serde_json::from_value(manifest).map_err(|_| Error::internal())?;
            tools.push((
                destination,
                toml::to_string_pretty(&value).map_err(|_| Error::internal())?,
            ));
        }
        Ok(Self {
            path,
            document,
            old,
            tools,
        })
    }

    pub fn write(mut self, token_file: Option<&Path>, token_env: Option<&str>) -> Result<Value> {
        let publisher: Value =
            serde_json::from_str(include_str!("../../../site/.well-known/schemapin.json"))
                .map_err(|_| Error::internal())?;
        let mut connection = json!({"command":"blob", "public_key_pem":publisher["public_key_pem"],
            "public_key_url":"https://blob.locker/.well-known/schemapin.json",
            "blob":{"socket":blob_client::socket()?}});
        if let Some(name) = token_env {
            connection["blob"]["token_env"] = json!(name);
        } else if let Some(path) = token_file {
            connection["blob"]["token_file"] = json!(path);
        } else {
            return Err(Error::invalid("A scoped token source is required"));
        }
        self.document["servers"]
            .as_table_mut()
            .ok_or_else(Error::internal)?
            .insert(
                "blob".into(),
                serde_json::from_value(connection).map_err(|_| Error::internal())?,
            );
        let text = toml::to_string_pretty(&self.document).map_err(|_| Error::internal())?;
        let changed = text != self.old;
        let backup = if changed {
            let backup = crate::connect::backup(&self.path)?;
            lockerd::config::private_write(&self.path, text.as_bytes())?;
            backup
        } else {
            None
        };
        let mut created = Vec::new();
        for (path, content) in self.tools {
            // Refuse a file introduced after preflight instead of replacing it.
            std::fs::create_dir_all(path.parent().ok_or_else(Error::internal)?)
                .map_err(|_| Error::internal())?;
            use std::io::Write;
            let mut file = std::fs::File::create_new(&path).map_err(|_| {
                Error::invalid("Tool manifest appeared during setup; retry after review")
            })?;
            file.write_all(content.as_bytes())
                .and_then(|_| file.sync_all())
                .map_err(|_| Error::internal())?;
            created.push(path);
        }
        Ok(
            json!({"client":"symbiont","configured":true,"changed":changed,"path":self.path,
            "backup":backup,"tools_created":created,
            "token_name":token_file.and_then(|p| p.file_stem()).and_then(|s| s.to_str()),
            "next":"Use a Symbiont build with the Blob runtime broker. Review project policy, start the Blob daemon, then validate tools and run your agent."}),
        )
    }
}
