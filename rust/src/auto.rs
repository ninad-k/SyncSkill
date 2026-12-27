//! The unattended run that the scheduler starts, and what it records.

use std::fs;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::env::{self, Ctx};
use crate::mcp;
use crate::paths::dirname;
use crate::store::{NEWLINE, load_json, write_json};
use crate::sync::{apply, manifest, plan};
use crate::{At, Res, clock, pyjson};

/// Unattended runs skip shared skills changed this recently: they may still be uploading.
const SETTLE_SECONDS: f64 = 120.0;
const LOCK_STALE_SECONDS: f64 = 1800.0;
const BACKUP_DAYS: f64 = 30.0;
const LOG_LINES: usize = 500;

/// One sync at a time on this machine. A lock older than 30 minutes is stale. The lock
/// file is removed when the value is dropped.
pub struct Lock {
    path: PathBuf,
}

impl Lock {
    pub fn take(ctx: &Ctx) -> Res<Lock> {
        let path = &ctx.lock_file;
        fs::create_dir_all(&ctx.claude_dir).at("create the folder", &ctx.claude_dir)?;
        if let Ok(modified) = fs::metadata(path).and_then(|m| m.modified())
            && clock::now() - clock::seconds(modified) > LOCK_STALE_SECONDS
        {
            let _ = fs::remove_file(path);
        }
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(mut file) => {
                file.write_all(std::process::id().to_string().as_bytes())
                    .at("write", path)?;
                Ok(Lock { path: path.clone() })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err("another sync is running".into())
            }
            Err(e) => Err(format!("cannot create {}: {e}", path.display())),
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// The folder in the shared folder where this machine records its unattended runs.
fn machine_dir(sync_dir: &Path) -> PathBuf {
    sync_dir.join("machines").join(env::machine())
}

/// Remove backup folders older than `days`. Only real folders directly inside `.backup`
/// are removed, and nothing whose name starts with a dot.
pub fn prune_backups(sync_dir: &Path, days: f64) {
    let cutoff = clock::now() - days * 86400.0;
    let Ok(entries) = fs::read_dir(sync_dir.join(".backup")) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let path = entry.path();
        let is_real_folder = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
        let modified = fs::metadata(&path)
            .and_then(|m| m.modified())
            .map(clock::seconds);
        if is_real_folder && modified.is_ok_and(|t| t < cutoff) {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Add a line to this machine's `sync.log`, keeping the last [`LOG_LINES`] lines.
pub fn append_log(sync_dir: &Path, line: &str) -> Res<()> {
    let path = machine_dir(sync_dir).join("sync.log");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).at("create the folder", parent)?;
    }
    let old = fs::read(&path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let mut lines = pyjson::splitlines(&old);
    let keep = lines.len().saturating_sub(LOG_LINES - 1);
    lines.drain(..keep);
    lines.push(line);
    fs::write(&path, lines.join(NEWLINE) + NEWLINE).at("write", &path)
}

/// Everything that is safe without a person: skills that exist or changed on one side
/// only, manifest updates, missing uv tools. Conflicts, MCP servers and secrets are left
/// for an interactive `/claude-sync` and listed in the status.
///
/// Returns the status of the run. It holds `error` when the run failed, and never fails
/// itself: an unattended run records what went wrong instead of stopping silently.
pub fn auto(ctx: &Ctx, sync_dir: &Path) -> Value {
    let mut status = Map::new();
    status.insert("run_at".into(), json!(clock::run_stamp()));
    status.insert("machine".into(), json!(env::machine()));
    status.insert("ok".into(), json!(false));

    match catch_unwind(AssertUnwindSafe(|| run(ctx, sync_dir))) {
        Ok(Ok(done)) => status.extend(done),
        Ok(Err(error)) => {
            status.insert("error".into(), json!(error));
        }
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "the run stopped unexpectedly".into());
            status.insert("error".into(), json!(message));
        }
    }
    let status = Value::Object(status);

    // A local copy, readable even when the shared folder is not.
    let _ = write_json(&ctx.last_run_file, &status);
    if sync_dir.is_dir() {
        // Never create the folder just to report that it is missing.
        let _ = record(sync_dir, &status);
    }
    status
}

/// The part of the run that holds the lock. Returns the fields to add to the status.
fn run(ctx: &Ctx, sync_dir: &Path) -> Res<Map<String, Value>> {
    if !sync_dir.is_dir() && !dirname(sync_dir).is_dir() {
        return Err(format!("sync folder not reachable: {}", sync_dir.display()));
    }
    let _lock = Lock::take(ctx)?;
    let p = plan(ctx, sync_dir, SETTLE_SECONDS)?;
    let done = apply(ctx, sync_dir, Some("all"), Some("all"), Some(&p))?;
    let (_, added) = manifest(ctx, sync_dir, None, None)?;

    let (mut installed, mut failed) = (Vec::new(), Vec::new());
    let uv = mcp::find_uv(ctx);
    for tool in &p.uv_missing {
        match &uv {
            None => failed.push(format!("{tool}: uv is not installed")),
            Some(uv) => match mcp::uv_install(uv.as_os_str(), tool) {
                Ok(()) => installed.push(tool.clone()),
                Err(why) => failed.push(format!("{tool}: {why}")),
            },
        }
    }
    prune_backups(sync_dir, BACKUP_DAYS);

    let mcp_to_add: Vec<&Value> = p.mcp_missing.iter().map(|server| &server["name"]).collect();
    let needs_you = !p.conflicts.is_empty()
        || !p.mcp_missing.is_empty()
        || !p.mcp_differs.is_empty()
        || !failed.is_empty();
    let added: Map<String, Value> = added
        .into_iter()
        .filter(|(_, names)| names.as_array().is_some_and(|a| !a.is_empty()))
        .collect();

    let mut out = Map::new();
    out.insert("ok".into(), json!(failed.is_empty()));
    out.insert("pushed".into(), json!(done.pushed));
    out.insert("pulled".into(), json!(done.pulled));
    if !done.unlinked.is_empty() {
        out.insert("unlinked".into(), json!(done.unlinked));
    }
    out.insert("conflicts".into(), json!(p.conflicts));
    out.insert("settling".into(), json!(p.settling));
    out.insert("manifest_added".into(), Value::Object(added));
    out.insert("uv_installed".into(), json!(installed));
    out.insert("uv_failed".into(), json!(failed));
    out.insert("mcp_to_add".into(), json!(mcp_to_add));
    out.insert("mcp_differs".into(), json!(p.mcp_differs));
    out.insert("needs_you".into(), json!(needs_you));
    Ok(out)
}

/// Write the status and a log line into this machine's folder in the shared folder.
fn record(sync_dir: &Path, status: &Value) -> Res<()> {
    write_json(&machine_dir(sync_dir).join("last-run.json"), status)?;
    let count = |key: &str| status[key].as_array().map_or(0, Vec::len);
    let summary = match status.get("error").and_then(Value::as_str) {
        Some(error) => format!("error: {error}"),
        None => format!(
            "pushed {}, pulled {}, conflicts {}, uv installed {}{}",
            count("pushed"),
            count("pulled"),
            count("conflicts"),
            count("uv_installed"),
            if status["needs_you"] == json!(true) {
                ", needs /claude-sync"
            } else {
                ""
            },
        ),
    };
    let run_at = status["run_at"].as_str().unwrap_or_default();
    append_log(sync_dir, &format!("{run_at}  {summary}"))
}

/// The last unattended run recorded by every machine, by machine name.
pub fn all_status(sync_dir: &Path) -> Value {
    let mut machines: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(sync_dir.join("machines")) {
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string()
                && !name.starts_with('.')
                && fs::symlink_metadata(entry.path().join("last-run.json")).is_ok()
            {
                machines.push(name);
            }
        }
    }
    // In the order of the files' full paths, as the Python tool lists them.
    let sep = std::path::MAIN_SEPARATOR;
    machines.sort_by_key(|name| format!("{name}{sep}"));
    let mut out = Map::new();
    for name in machines {
        let file = sync_dir.join("machines").join(&name).join("last-run.json");
        out.insert(name, load_json(&file).unwrap_or_else(|| json!({})));
    }
    Value::Object(out)
}
