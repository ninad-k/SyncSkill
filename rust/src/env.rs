//! Where this machine keeps its Claude Code setup, and where the shared folder is.

use std::fs;
use std::path::{Path, PathBuf};

use crate::Res;
use crate::paths::text;

/// The files of one machine. Everything hangs off the home folder, which
/// `CLAUDE_SYNC_HOME` can replace, as it does for the Python tool and its tests.
pub struct Ctx {
    pub home: PathBuf,
    /// `~/.claude`
    pub claude_dir: PathBuf,
    /// `~/.claude/skills`
    pub skills: PathBuf,
    /// The hash of each skill as of this machine's last sync, for each shared folder.
    pub state_file: PathBuf,
    pub lock_file: PathBuf,
    /// A copy of the last unattended run, readable even when the shared folder is not.
    pub last_run_file: PathBuf,
}

impl Ctx {
    pub fn from_env() -> Res<Ctx> {
        let home = match std::env::var_os("CLAUDE_SYNC_HOME").filter(|h| !h.is_empty()) {
            Some(h) => PathBuf::from(h),
            None => user_home().ok_or("cannot find your home folder: set CLAUDE_SYNC_HOME")?,
        };
        Ok(Ctx::at(home))
    }

    pub fn at(home: PathBuf) -> Ctx {
        let claude_dir = home.join(".claude");
        Ctx {
            skills: claude_dir.join("skills"),
            state_file: claude_dir.join("claude-sync-state.json"),
            lock_file: claude_dir.join("claude-sync.lock"),
            last_run_file: claude_dir.join("claude-sync-last-run.json"),
            claude_dir,
            home,
        }
    }

    /// The home folder as the text that is swapped for `{HOME}` in shared MCP settings.
    pub fn home_text(&self) -> String {
        text(&self.home)
    }
}

/// `os.path.expanduser("~")`.
pub fn user_home() -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    if home.as_os_str().is_empty() {
        return None;
    }
    // Python drops trailing slashes from $HOME; the text has to match for `{HOME}`.
    let text = home.to_string_lossy();
    let trimmed = text.trim_end_matches('/');
    if cfg!(unix) && trimmed.len() != text.len() && !trimmed.is_empty() {
        return Some(PathBuf::from(trimmed));
    }
    Some(home)
}

/// The name of this machine: the folder its unattended runs are recorded under.
pub fn machine() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

/// `CLAUDE_SYNC_DIR` if set, else `ClaudeSync` inside the first OneDrive folder found.
pub fn default_dir(ctx: &Ctx) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_SYNC_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("OneDrive").filter(|d| !d.is_empty()) {
        candidates.push(PathBuf::from(dir));
    }
    candidates.push(ctx.home.join("OneDrive"));
    candidates.extend(mac_cloud_folders(
        &ctx.home.join("Library").join("CloudStorage"),
    ));
    candidates
        .into_iter()
        .find(|c| c.is_dir())
        .map(|c| c.join("ClaudeSync"))
}

/// The `OneDrive*` folders macOS keeps under `~/Library/CloudStorage`, sorted by name.
fn mac_cloud_folders(cloud: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(cloud) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let name = if cfg!(windows) {
                name.to_lowercase()
            } else {
                name
            };
            name.starts_with(if cfg!(windows) {
                "onedrive"
            } else {
                "OneDrive"
            })
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}
