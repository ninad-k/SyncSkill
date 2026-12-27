//! `plan`, `apply` and `manifest`: compare this machine with the shared folder, copy
//! skills, and record what this machine has.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::env::Ctx;
use crate::mcp::{self, local_mcp, localise, portable};
use crate::paths::{below, text};
use crate::store::{
    self, load_manifest, load_state, manifest_path, names_in, save_manifest, save_state,
};
use crate::tree::{copy_skill, digest};
use crate::{At, Res, clock, pyjson};

/// The names of the skills in `root`: its folders that hold a `SKILL.md`.
fn skill_names(root: &Path) -> Res<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    if !root.is_dir() {
        return Ok(names);
    }
    for entry in fs::read_dir(root).at("list", root)? {
        let entry = entry.at("list", root)?;
        // A name that is not valid Unicode cannot be written to JSON, so it is not synced.
        if let Ok(name) = entry.file_name().into_string()
            && entry.path().join("SKILL.md").is_file()
        {
            names.insert(name);
        }
    }
    Ok(names)
}

/// What differs between this machine and the shared folder.
pub struct Plan {
    sync_dir: PathBuf,
    manifest_exists: bool,
    manifest_updated: Value,
    pub push: Vec<String>,
    pub pull: Vec<String>,
    pub conflicts: Vec<Value>,
    pub settling: Vec<String>,
    identical: Vec<String>,
    pub mcp_missing: Vec<Value>,
    mcp_not_in_manifest: Vec<String>,
    pub mcp_differs: Vec<String>,
    uv_installed: bool,
    pub uv_missing: Vec<String>,
    uv_not_in_manifest: Vec<String>,
    account_plugins: Value,
    connectors: Value,
    /// The hash of this machine's copy of each skill.
    local_hash: BTreeMap<String, String>,
}

impl Plan {
    /// The plan as the `plan` command prints it.
    pub fn to_json(&self) -> Value {
        json!({
            "sync_dir": text(&self.sync_dir),
            "manifest_exists": self.manifest_exists,
            "manifest_updated": self.manifest_updated,
            "skills": {
                "push": self.push,
                "pull": self.pull,
                "conflicts": self.conflicts,
                "settling": self.settling,
                "identical": self.identical.len(),
            },
            "mcp": {
                "missing_here": self.mcp_missing,
                "not_in_manifest": self.mcp_not_in_manifest,
                "differs_from_manifest": self.mcp_differs,
            },
            "uv": {
                "uv_installed": self.uv_installed,
                "missing_here": self.uv_missing,
                "not_in_manifest": self.uv_not_in_manifest,
            },
            "account": {"plugins": self.account_plugins, "connectors": self.connectors},
        })
    }
}

/// Compare this machine with `sync_dir`. Changes nothing.
///
/// Skills use a three-way comparison against the hash recorded at the last sync, so an
/// edit on one side is copied over, and only an edit on both sides is a conflict. With
/// `settle`, a shared copy changed less than that many seconds ago is left for later: it
/// may still be uploading.
pub fn plan(ctx: &Ctx, sync_dir: &Path, settle: f64) -> Res<Plan> {
    let remote_skills = sync_dir.join("skills");
    let (here, there) = (skill_names(&ctx.skills)?, skill_names(&remote_skills)?);
    let base = load_state(ctx, sync_dir);
    let (mut push, mut pull, mut conflicts) = (Vec::new(), Vec::new(), Vec::new());
    let (mut settling, mut identical) = (Vec::new(), Vec::new());
    let mut local_hash = BTreeMap::new();

    for name in here.union(&there) {
        let local = if here.contains(name) {
            Some(digest(&ctx.skills.join(name))?)
        } else {
            None
        };
        let remote = if there.contains(name) {
            Some(digest(&remote_skills.join(name))?)
        } else {
            None
        };
        if let Some((hash, _)) = &local {
            local_hash.insert(name.clone(), hash.clone());
        }
        let was = base.get(name).and_then(Value::as_str);
        // The synced copy changed; skip it while it may still be uploading.
        let mut pull_or_wait = |remote_time: f64| {
            if settle > 0.0 && clock::now() - remote_time < settle {
                settling.push(name.clone());
            } else {
                pull.push(name.clone());
            }
        };
        match (&local, &remote) {
            (None, None) => {}
            (Some(_), None) => push.push(name.clone()),
            (None, Some((_, remote_time))) => pull_or_wait(*remote_time),
            (Some((l, _)), Some((r, _))) if l == r => identical.push(name.clone()),
            (Some((l, _)), Some((_, remote_time))) if was == Some(l.as_str()) => {
                pull_or_wait(*remote_time)
            }
            (Some(_), Some((r, _))) if was == Some(r.as_str()) => push.push(name.clone()),
            (Some((_, local_time)), Some((_, remote_time))) => conflicts.push(json!({
                "name": name,
                "newer": if local_time >= remote_time { "local" } else { "remote" },
                "local_modified": clock::stamp(*local_time),
                "remote_modified": clock::stamp(*remote_time),
            })),
        }
    }

    let manifest = load_manifest(sync_dir)?;
    let shared = manifest["mcp"].as_object().cloned().unwrap_or_default();
    let mine = local_mcp(ctx);
    let shared_names: BTreeSet<&String> = shared.keys().collect();
    let my_names: BTreeSet<&String> = mine.keys().collect();

    let mut mcp_missing = Vec::new();
    for name in shared_names.difference(&my_names) {
        let config = localise(ctx, &shared[*name])?;
        let needs = mcp::needs_values(&config);
        mcp_missing.push(json!({"name": name, "config": config, "needs_values": needs}));
    }
    let mut mcp_differs = Vec::new();
    for name in my_names.intersection(&shared_names) {
        if !pyjson::eq(&portable(ctx, &mine[*name])?, &shared[*name]) {
            mcp_differs.push((*name).clone());
        }
    }

    let tools = mcp::uv_tools(ctx);
    let have: BTreeSet<String> = tools.iter().flatten().cloned().collect();
    let want: BTreeSet<String> = names_in(&manifest, "uv_tools", sync_dir)?
        .into_iter()
        .collect();

    Ok(Plan {
        sync_dir: sync_dir.to_path_buf(),
        manifest_exists: manifest_path(sync_dir).is_file(),
        manifest_updated: manifest.get("updated").cloned().unwrap_or(Value::Null),
        push,
        pull,
        conflicts,
        settling,
        identical,
        mcp_missing,
        mcp_not_in_manifest: my_names
            .difference(&shared_names)
            .map(|n| (*n).clone())
            .collect(),
        mcp_differs,
        uv_installed: tools.is_some(),
        uv_missing: want.difference(&have).cloned().collect(),
        uv_not_in_manifest: have.difference(&want).cloned().collect(),
        account_plugins: manifest["account_plugins"].clone(),
        connectors: manifest["connectors"].clone(),
        local_hash,
    })
}

/// The names in a `--push` or `--pull` value: a comma-separated list, or `all` for
/// `default`.
fn names(arg: Option<&str>, default: &[String]) -> Vec<String> {
    match arg {
        None | Some("") => Vec::new(),
        Some("all") => default.to_vec(),
        Some(list) => list
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .collect(),
    }
}

/// A skill name must be a plain folder name, never a path.
fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// What `apply` did.
pub struct Applied {
    pub pushed: Vec<String>,
    pub pulled: Vec<String>,
    /// The backup folder, if anything was overwritten.
    pub backup: Option<PathBuf>,
    /// Links in this machine's skills that a pull replaced by real copies, as `skill/path`.
    pub unlinked: Vec<String>,
}

impl Applied {
    pub fn to_json(&self) -> Value {
        let mut done = json!({"pushed": self.pushed, "pulled": self.pulled});
        if let Some(backup) = &self.backup {
            done["backup"] = json!(text(backup));
        }
        if !self.unlinked.is_empty() {
            done["unlinked"] = json!(self.unlinked);
        }
        done
    }
}

/// Copy skills to the shared folder (`push`) and from it (`pull`). Each is a list of
/// names or `all`, which means what the plan lists and so never a conflict. Whatever a
/// copy overwrites is backed up first.
pub fn apply(
    ctx: &Ctx,
    sync_dir: &Path,
    push: Option<&str>,
    pull: Option<&str>,
    planned: Option<&Plan>,
) -> Res<Applied> {
    let fresh;
    let p = match planned {
        Some(p) => p,
        None => {
            fresh = plan(ctx, sync_dir, 0.0)?;
            &fresh
        }
    };
    let remote_skills = sync_dir.join("skills");
    let backup = sync_dir.join(".backup").join(clock::backup_stamp());
    let (push_names, pull_names) = (names(push, &p.push), names(pull, &p.pull));

    let bad: Vec<&str> = push_names
        .iter()
        .chain(&pull_names)
        .filter(|n| !valid_name(n))
        .map(String::as_str)
        .collect();
    if !bad.is_empty() {
        return Err(format!("not a skill name: {}", bad.join(", ")));
    }
    let overlap: BTreeSet<&str> = push_names
        .iter()
        .filter(|n| pull_names.contains(n))
        .map(String::as_str)
        .collect();
    if !overlap.is_empty() {
        return Err(format!(
            "both pushed and pulled: {}",
            Vec::from_iter(overlap).join(", ")
        ));
    }

    let mut state = load_state(ctx, sync_dir);
    for name in &p.identical {
        state.insert(name.clone(), json!(p.local_hash[name]));
    }
    let mut done = Applied {
        pushed: Vec::new(),
        pulled: Vec::new(),
        backup: None,
        unlinked: Vec::new(),
    };
    let jobs = push_names
        .iter()
        .map(|n| (n, true))
        .chain(pull_names.iter().map(|n| (n, false)));
    for (name, pushing) in jobs {
        let (from, to, side) = if pushing {
            (&ctx.skills, &remote_skills, "remote")
        } else {
            (&remote_skills, &ctx.skills, "local")
        };
        let src = from.join(name);
        if !src.join("SKILL.md").is_file() {
            return Err(format!(
                "no {} skill named {name}",
                if pushing { "local" } else { "synced" }
            ));
        }
        let gone = copy_skill(&src, &to.join(name), &backup.join(side))?;
        state.insert(name.clone(), json!(digest(&src)?.0));
        if pushing {
            done.pushed.push(name.clone());
        } else {
            done.unlinked
                .extend(gone.iter().map(|link| below(link, &ctx.skills)));
            done.pulled.push(name.clone());
        }
        save_state(ctx, sync_dir, &state)?; // after every copy, so a crash loses nothing
    }
    save_state(ctx, sync_dir, &state)?;
    if backup.is_dir() {
        done.backup = Some(backup);
    }
    Ok(done)
}

/// Add this machine's MCP servers and uv tools to the manifest, plus the account plugins
/// and connectors given. Entries are only ever added.
///
/// Returns the path of the manifest and what was added to each of its parts.
pub fn manifest(
    ctx: &Ctx,
    sync_dir: &Path,
    plugins: Option<&str>,
    connectors: Option<&str>,
) -> Res<(PathBuf, Map<String, Value>)> {
    let mut m = load_manifest(sync_dir)?;
    let mut added = Map::new();

    let mut new_servers = Vec::new();
    for (name, config) in &local_mcp(ctx) {
        if m["mcp"].get(name).is_none() {
            m["mcp"][name] = portable(ctx, config)?;
            new_servers.push(name.clone());
        }
    }
    added.insert("mcp".into(), json!(new_servers));

    let lists = [
        mcp::uv_tools(ctx).unwrap_or_default(),
        names(plugins, &[]),
        names(connectors, &[]),
    ];
    for (key, new) in store::LISTS.iter().zip(lists) {
        let old: BTreeSet<String> = names_in(&m, key, sync_dir)?.into_iter().collect();
        let new: BTreeSet<String> = new.into_iter().collect();
        added.insert(
            (*key).into(),
            json!(new.difference(&old).collect::<Vec<_>>()),
        );
        m.insert((*key).into(), json!(old.union(&new).collect::<Vec<_>>()));
    }
    save_manifest(sync_dir, &mut m)?;
    Ok((manifest_path(sync_dir), added))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_splits_a_list_and_understands_all() {
        let default = vec!["a".to_string(), "b".to_string()];
        assert!(names(None, &default).is_empty());
        assert!(names(Some(""), &default).is_empty());
        assert_eq!(names(Some("all"), &default), default);
        assert_eq!(names(Some(" x, y ,,z "), &default), ["x", "y", "z"]);
        assert_eq!(names(Some("all,x"), &default), ["all", "x"]);
    }

    #[test]
    fn a_skill_name_is_never_a_path() {
        for good in ["alpha", "my skill", "a.b", "..."] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "../x", "a\\b", "C:x", "/abs"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
