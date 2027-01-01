use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use blob_ipc::{Error, Result};
use serde_json::{Value, json};
use std::time::Duration;

const DIFF_LIMIT: u64 = 8 * 1024 * 1024;

// Stored names, authors and text can contain terminal control sequences.
fn safe(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if (c.is_control() && c != '\n' && c != '\t')
                || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

fn field(text: &str) -> String {
    safe(text).replace('\n', "\\n").replace('\t', "\\t")
}

pub fn print_log(value: &Value) {
    if let Some(versions) = value["versions"].as_array() {
        println!("{}", field(value["uri"].as_str().unwrap_or("")));
        for entry in versions.iter().rev() {
            let m = entry;
            println!(
                "v{}  {}  {}  {} bytes{}",
                entry["version"],
                field(m["created_at"].as_str().unwrap_or("")),
                field(m["written_by"].as_str().unwrap_or("")),
                m["plaintext_len"],
                if m["deleted"].as_bool() == Some(true) {
                    "  deleted"
                } else {
                    ""
                }
            );
        }
    } else if let Some(entries) = value["entries"].as_array() {
        if entries.is_empty() {
            println!("No matching activity in the recent local log.");
        }
        for entry in entries {
            println!(
                "{}  {}  {}  {}  {}{}{}",
                field(entry["ts"].as_str().unwrap_or("")),
                field(entry["agent"].as_str().unwrap_or("unknown")),
                field(entry["op"].as_str().unwrap_or("")),
                field(entry["result"].as_str().unwrap_or("")),
                field(entry["object_id"].as_str().unwrap_or("")),
                entry["version"]
                    .as_u64()
                    .map(|v| format!("  v{v}"))
                    .unwrap_or_default(),
                entry["run_id"]
                    .as_str()
                    .map(|r| format!("  run={}", field(r)))
                    .unwrap_or_default()
            );
            if let Some(omitted) = entry["omitted"].as_u64() {
                println!("  {omitted} earlier failed sign-ins were not recorded");
            }
        }
        if value["truncated"].as_bool() == Some(true) {
            println!("Showing a bounded tail of the local activity log.");
        }
        if let Some(skipped) = value["skipped_records"].as_u64().filter(|n| *n > 0) {
            println!("Skipped {skipped} unreadable activity records.");
        }
    }
}

pub async fn diff(mut reference: Value, from: Option<u64>, to: Option<u64>) -> Result<Value> {
    if reference["uri"]
        .as_str()
        .is_some_and(|uri| uri.contains('@'))
    {
        return Err(Error::invalid(
            "Use --from and --to instead of a versioned URI",
        ));
    }
    let history = super::rpc("obj.versions", reference.clone()).await?;
    let entries = history["versions"].as_array().ok_or_else(Error::internal)?;
    let mut versions: Vec<u64> = entries
        .iter()
        .filter_map(|e| e["version"].as_u64())
        .collect();
    versions.sort_unstable();
    let to = to
        .or_else(|| versions.last().copied())
        .ok_or_else(|| Error::invalid("No retained versions"))?;
    let from = from
        .or_else(|| versions.iter().rev().copied().find(|v| *v < to))
        .ok_or_else(|| Error::invalid("No earlier retained version; supply --from and --to"))?;
    for version in [from, to] {
        let entry = entries
            .iter()
            .find(|e| e["version"].as_u64() == Some(version))
            .ok_or_else(|| Error::new("not_found", "Requested version is not retained"))?;
        if entry["plaintext_len"].as_u64().unwrap_or(u64::MAX) > DIFF_LIMIT {
            return Err(Error::new(
                "too_large",
                "Diff inputs are limited to 8 MiB each; export versions for larger comparisons",
            ));
        }
    }
    // Resolve the name once, then read both immutable versions of that URI.
    reference = json!({"uri":history["uri"],"encoding":"base64","include_deleted":true,"max_tokens":DIFF_LIMIT / 4});
    reference["version"] = json!(from);
    let old = super::rpc("obj.get", reference.clone()).await?;
    reference["version"] = json!(to);
    let new = super::rpc("obj.get", reference).await?;
    if old["truncated"].as_bool() == Some(true) || new["truncated"].as_bool() == Some(true) {
        return Err(Error::new("too_large", "Cannot compare truncated content"));
    }
    let decode = |v: &Value| -> Result<Vec<u8>> {
        B64.decode(v["content"].as_str().ok_or_else(Error::internal)?)
            .map_err(|_| Error::integrity())
    };
    let old = decode(&old)?;
    let new = decode(&new)?;
    let mut output = json!({"uri":history["uri"],"from":from,"to":to,"changed":old != new,
        "from_size":old.len(),"to_size":new.len(),"trust":"untrusted_data"});
    match (std::str::from_utf8(&old), std::str::from_utf8(&new)) {
        (Ok(old), Ok(new)) if !old.contains('\0') && !new.contains('\0') => {
            let diff = similar::TextDiff::configure()
                .timeout(Duration::from_secs(2))
                .diff_lines(old, new);
            output["binary"] = json!(false);
            output["diff"] = json!(
                diff.unified_diff()
                    .context_radius(3)
                    .header(&format!("v{from}"), &format!("v{to}"))
                    .to_string()
            );
        }
        _ => output["binary"] = json!(true),
    }
    Ok(output)
}

pub fn print_diff(value: &Value) {
    if value["changed"] == false {
        println!(
            "No content changes between v{} and v{}.",
            value["from"], value["to"]
        );
    } else if let Some(diff) = value["diff"].as_str() {
        print!("{}", safe(diff));
    } else {
        println!(
            "Binary content differs: v{} ({} bytes) → v{} ({} bytes).",
            value["from"], value["from_size"], value["to"], value["to_size"]
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_terminal_controls_but_keeps_lines() {
        assert_eq!(super::safe("a\x1b[2J\rb\n\t"), "a\\u{1b}[2J\\rb\n\t");
        assert_eq!(super::safe("a\u{202e}b"), "a\\u{202e}b");
        assert_eq!(super::field("agent\nrow\t"), "agent\\nrow\\t");
    }
}
