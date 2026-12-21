//! Bounded, administrator-only view of the machine's local activity journal.
use blob_ipc::{Error, Result};
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};

const TAIL_BYTES: u64 = 8 * 1024 * 1024;

pub fn read(params: &Value) -> Result<Value> {
    let limit = params
        .get("limit")
        .map_or(Some(50), Value::as_u64)
        .filter(|n| (1..=1000).contains(n))
        .ok_or_else(|| Error::invalid("Limit must be 1–1000"))? as usize;
    let filter = |key| -> Result<Option<&str>> {
        match params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.len() <= 128 => Ok(Some(s)),
            _ => Err(Error::invalid(
                "Activity filters must be strings up to 128 bytes",
            )),
        }
    };
    let agent = filter("agent")?;
    let run_id = filter("run_id")?;
    let root = blob_fs::Root::open(&blob_client::home()?).map_err(|_| Error::internal())?;
    let mut file = match root.read(std::path::Path::new("audit.log")) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({"entries":[],"truncated":false}));
        }
        Err(_) => return Err(Error::internal()),
    };
    let length = file.metadata().map_err(|_| Error::internal())?.len();
    let offset = length.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(offset))
        .map_err(|_| Error::internal())?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::internal())?;
    let start = if offset > 0 {
        bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |p| p + 1)
    } else {
        0
    };
    let mut entries = Vec::new();
    let mut skipped = 0;
    let mut truncated = offset > 0;
    // A writer may have appended a partial last line. Never treat it as a record.
    let end = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(start, |p| p + 1);
    for line in bytes[start..end]
        .split(|b| *b == b'\n')
        .rev()
        .filter(|line| !line.is_empty())
    {
        let value: Value = match serde_json::from_slice(line) {
            Ok(value) => value,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        if agent.is_some_and(|s| value["agent"].as_str() != Some(s))
            || run_id.is_some_and(|s| value["run_id"].as_str() != Some(s))
        {
            continue;
        }
        if entries.len() == limit {
            truncated = true;
            break;
        }
        // Return only documented fields; never relay arbitrary journal payloads.
        let entry: serde_json::Map<String, Value> = [
            "ts",
            "agent",
            "op",
            "uri",
            "namespace",
            "run_id",
            "version",
            "result",
        ]
        .iter()
        .filter_map(|key| value.get(key).map(|v| ((*key).to_owned(), v.clone())))
        .collect();
        entries.push(Value::Object(entry));
    }
    Ok(json!({"entries":entries,"truncated":truncated,"skipped_records":skipped,"local":true}))
}
