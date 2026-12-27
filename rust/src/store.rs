//! The JSON files: this machine's state and the shared manifest.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::env::Ctx;
use crate::paths::{normcase, text};
use crate::{At, Res, clock, pyjson};

/// The end of a line in a text file, as Python's text mode writes it on this system.
pub const NEWLINE: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// A JSON file's content, or `None` when it is missing, unreadable or not JSON.
pub fn load_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Write JSON with sorted keys and a two-space indent, beside the target and then renamed
/// over it, so a reader never sees half a file.
pub fn write_json(path: &Path, data: &Value) -> Res<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).at("create the folder", parent)?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let text = (pyjson::pretty_sorted(data) + "\n").replace('\n', NEWLINE);
    fs::write(&tmp, text).at("write", &tmp)?;
    fs::rename(&tmp, path).at("write", path)
}

/// The key of a shared folder in the state file.
fn state_key(sync_dir: &Path) -> String {
    normcase(&text(sync_dir))
}

fn all_state(ctx: &Ctx) -> Map<String, Value> {
    match load_json(&ctx.state_file) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// Hash of each skill as of this machine's last sync with `sync_dir`.
pub fn load_state(ctx: &Ctx, sync_dir: &Path) -> Map<String, Value> {
    match all_state(ctx).remove(&state_key(sync_dir)) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

pub fn save_state(ctx: &Ctx, sync_dir: &Path, skills: &Map<String, Value>) -> Res<()> {
    let mut data = all_state(ctx);
    data.insert(state_key(sync_dir), Value::Object(skills.clone()));
    write_json(&ctx.state_file, &Value::Object(data))
}

pub fn manifest_path(sync_dir: &Path) -> PathBuf {
    sync_dir.join("manifest.json")
}

/// The four lists every machine adds to. Keys missing from the file count as empty.
pub const LISTS: [&str; 3] = ["uv_tools", "account_plugins", "connectors"];

/// The shared manifest, with every expected key present.
///
/// A file that cannot be read counts as empty, as it does for the Python tool. A file
/// that is JSON but not shaped like a manifest is an error: writing it back would lose
/// whatever is in it.
pub fn load_manifest(sync_dir: &Path) -> Res<Map<String, Value>> {
    let path = manifest_path(sync_dir);
    let mut m = match load_json(&path) {
        None => Map::new(),
        Some(Value::Object(m)) => m,
        Some(_) => return Err(format!("{} does not hold a JSON object", path.display())),
    };
    if !m.entry("mcp").or_insert_with(|| json!({})).is_object() {
        return Err(format!("{}: \"mcp\" is not an object", path.display()));
    }
    for key in LISTS {
        m.entry(key).or_insert_with(|| json!([]));
    }
    Ok(m)
}

/// The names in one of the manifest's lists.
pub fn names_in(m: &Map<String, Value>, key: &str, sync_dir: &Path) -> Res<Vec<String>> {
    let wrong = || {
        format!(
            "{}: \"{key}\" is not a list of names",
            manifest_path(sync_dir).display()
        )
    };
    let list = m.get(key).and_then(Value::as_array).ok_or_else(wrong)?;
    list.iter()
        .map(|v| v.as_str().map(str::to_string).ok_or_else(wrong))
        .collect()
}

pub fn save_manifest(sync_dir: &Path, m: &mut Map<String, Value>) -> Res<()> {
    m.insert("updated".into(), json!(clock::today()));
    write_json(&manifest_path(sync_dir), &Value::Object(m.clone()))
}
