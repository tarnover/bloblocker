//! The machine's local activity journal: bounded writes and an
//! administrator-only view of its recent entries.
use blob_ipc::{Error, Result};
use serde_json::{Value, json};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    time::{Duration, Instant},
};

const CURRENT: &str = "audit.log";
const PREVIOUS: &str = "audit.log.1";
const TAIL_BYTES: u64 = 8 * 1024 * 1024;
/// Size at which the journal is set aside. One earlier journal is kept.
const MAX_JOURNAL: u64 = 32 * 1024 * 1024;
/// Failed sign-ins recorded per minute. Clients retry, and a flood of failures
/// must not push useful entries out of the journal.
const MAX_REJECTIONS: u32 = 10;

/// Serializes journal writes and limits entries for failed sign-ins.
#[derive(Default)]
pub struct Journal {
    window: Option<Instant>,
    recorded: u32,
    omitted: u64,
}
impl Journal {
    pub fn append(&self, home: &Path, entry: &Value) -> Result<()> {
        append(home, entry, MAX_JOURNAL).map_err(|_| Error::internal())
    }
    /// Count a failed sign-in. Returns how many earlier ones were left out if
    /// this one should be recorded.
    pub fn admit_rejection(&mut self, now: Instant) -> Option<u64> {
        if self
            .window
            .is_none_or(|start| now.duration_since(start) >= Duration::from_secs(60))
        {
            self.window = Some(now);
            self.recorded = 0;
        }
        if self.recorded == MAX_REJECTIONS {
            self.omitted += 1;
            return None;
        }
        self.recorded += 1;
        Some(std::mem::take(&mut self.omitted))
    }
}

fn append(home: &Path, entry: &Value, max: u64) -> std::io::Result<()> {
    let path = home.join(CURRENT);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() >= max) {
        // Recording activity matters more than the size limit, so keep using
        // the current journal if it cannot be set aside.
        let _ = std::fs::rename(&path, home.join(PREVIOUS));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(format!("{entry}\n").as_bytes())
}

/// The last `max` bytes of a journal, starting at a whole record, and whether
/// earlier records were left out. `None` if the file does not exist.
fn tail(root: &blob_fs::Root, name: &str, max: u64) -> std::io::Result<Option<(Vec<u8>, bool)>> {
    let mut file = match root.read(Path::new(name)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let offset = file.metadata()?.len().saturating_sub(max);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes)?;
    // An interrupted write can leave a partial last line. Never treat it as a record.
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |p| p + 1);
    bytes.truncate(end);
    if offset > 0 {
        let start = bytes.iter().position(|b| *b == b'\n').map_or(0, |p| p + 1);
        bytes.drain(..start);
    }
    Ok(Some((bytes, offset > 0)))
}

pub fn read(home: &Path, params: &Value) -> Result<Value> {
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
    let root = blob_fs::Root::open(home).map_err(|_| Error::internal())?;
    let (current, mut truncated) = tail(&root, CURRENT, TAIL_BYTES)
        .map_err(|_| Error::internal())?
        .unwrap_or_default();
    let mut bytes = Vec::new();
    if !truncated {
        let rest = TAIL_BYTES - current.len() as u64;
        (bytes, truncated) = tail(&root, PREVIOUS, rest)
            .map_err(|_| Error::internal())?
            .unwrap_or_default();
    }
    bytes.extend(current);
    let mut entries = Vec::new();
    let mut skipped = 0;
    for line in bytes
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
            "object_id",
            "run_id",
            "version",
            "result",
            "omitted",
        ]
        .iter()
        .filter_map(|key| value.get(key).map(|v| ((*key).to_owned(), v.clone())))
        .collect();
        entries.push(Value::Object(entry));
    }
    Ok(json!({"entries":entries,"truncated":truncated,"skipped_records":skipped,"local":true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(home: &Path) -> Vec<u64> {
        read(home, &json!({"limit":1000})).unwrap()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["version"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn journal_stays_bounded_and_readable_across_rotation() {
        let home = tempfile::tempdir().unwrap();
        assert!(entries(home.path()).is_empty());
        let line = format!("{}\n", json!({"version":10})).len() as u64;
        // Three records fill a journal; the fourth starts a new one.
        for n in 10..18 {
            append(home.path(), &json!({"version":n}), 3 * line).unwrap();
        }
        assert_eq!(entries(home.path()), [17, 16, 15, 14, 13]);
        let size = |name| std::fs::metadata(home.path().join(name)).unwrap().len();
        assert_eq!((size(PREVIOUS), size(CURRENT)), (3 * line, 2 * line));
    }

    #[test]
    fn partial_records_are_ignored() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(PREVIOUS), "{\"version\":1}\n{\"ver").unwrap();
        std::fs::write(home.path().join(CURRENT), "{\"version\":2}\n{\"ver").unwrap();
        assert_eq!(entries(home.path()), [2, 1]);
        let root = blob_fs::Root::open(home.path()).unwrap();
        let (bytes, cut) = tail(&root, CURRENT, 10).unwrap().unwrap();
        assert!(bytes.is_empty() && cut);
    }

    #[test]
    fn failed_sign_ins_are_limited_and_counted() {
        let mut journal = Journal::default();
        let start = Instant::now();
        for _ in 0..MAX_REJECTIONS {
            assert_eq!(journal.admit_rejection(start), Some(0));
        }
        for _ in 0..3 {
            assert_eq!(journal.admit_rejection(start), None);
        }
        let later = start + Duration::from_secs(60);
        assert_eq!(journal.admit_rejection(later), Some(3));
        assert_eq!(journal.admit_rejection(later), Some(0));
    }
}
