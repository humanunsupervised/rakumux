use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;
use session_core::usage::UsageEvent;

const MAX_META: u64 = 512 * 1024;

fn starting(value: &Value) -> Option<String> {
    fn object(value: &Value) -> Option<String> {
        let object = value.as_object()?;
        if object.len() != 2 || object.get("status")?.as_str()? != "starting" {
            return None;
        }
        let id = object.get("id")?.as_str()?;
        super::delegate::valid_id(id).then(|| id.to_owned())
    }

    if let Some(id) = object(value) {
        return Some(id);
    }
    let tuple = value.as_array()?;
    if tuple.len() != 3 || !tuple[0].is_string() || !tuple[2].is_null() {
        return None;
    }
    let encoded = tuple[1].as_str()?;
    object(&serde_json::from_str(encoded).ok()?)
}

pub fn launched(row: &Value) -> Vec<String> {
    if row.get("type").and_then(Value::as_str) != Some("response_item") {
        return Vec::new();
    }
    let payload = &row["payload"];
    if !matches!(
        payload.get("type").and_then(Value::as_str),
        Some("function_call_output" | "custom_tool_call_output")
    ) {
        return Vec::new();
    }
    let texts: Vec<&str> = match payload.get("output") {
        Some(Value::String(text)) => vec![text.as_str()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.get("text")?.as_str())
            .collect(),
        _ => return Vec::new(),
    };
    texts
        .into_iter()
        .filter_map(|text| {
            let value: Value = serde_json::from_str(text.trim()).ok()?;
            starting(&value)
        })
        .collect()
}

pub fn collect(home: &Path, machine: &str) -> Vec<UsageEvent> {
    let root = home.join(".local/state/delegate/jobs");
    if !fs::symlink_metadata(&root)
        .map(|metadata| metadata.file_type().is_dir())
        .unwrap_or(false)
    {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut jobs: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !super::delegate::valid_id(&name) || !entry.file_type().ok()?.is_dir() {
                return None;
            }
            Some((name, entry.path()))
        })
        .collect();
    jobs.sort_by(|a, b| b.0.cmp(&a.0));
    jobs.truncate(2000);
    jobs.into_iter()
        .filter_map(|(id, dir)| {
            let path = dir.join("meta.json");
            let metadata = fs::symlink_metadata(&path).ok()?;
            if !metadata.file_type().is_file() || metadata.len() > MAX_META {
                return None;
            }
            let bytes = fs::read(path).ok()?;
            if bytes.len() as u64 > MAX_META {
                return None;
            }
            let value: Value = serde_json::from_slice(&bytes).ok()?;
            if value.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                return None;
            }
            super::delegate::parse(&value, machine)
        })
        .collect()
}
