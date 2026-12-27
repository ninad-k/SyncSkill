//! User-scope MCP servers and uv tools on this machine.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::env::Ctx;
use crate::store::load_json;
use crate::{Res, proc, pyjson};

/// Stands for this machine's home folder in a shared MCP server's settings.
const HOME_TOKEN: &str = "{HOME}";
/// Stands for a value that is never shared: a secret the user has to supply.
pub const SET_ME: &str = "<SET_ME>";

/// The MCP servers in `~/.claude.json`, in the order the file lists them.
pub fn local_mcp(ctx: &Ctx) -> Map<String, Value> {
    match load_json(&ctx.home.join(".claude.json")) {
        Some(Value::Object(mut file)) => match file.remove("mcpServers") {
            Some(Value::Object(servers)) => servers,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

/// Swap one text for another everywhere in a value, the way the Python tool does it: in
/// the JSON text, so that keys are covered too and the escaping is the same.
fn swap(cfg: &Value, from: &str, to: &str) -> Res<Value> {
    let text = pyjson::compact(cfg).replace(from, to);
    serde_json::from_str(&text).map_err(|e| format!("cannot rewrite an MCP server's settings: {e}"))
}

/// Secret values out, home path templated, so the settings are safe to share.
pub fn portable(ctx: &Ctx, cfg: &Value) -> Res<Value> {
    let mut c = swap(cfg, &pyjson::escaped(&ctx.home_text()), HOME_TOKEN)?;
    if let Value::Object(settings) = &mut c {
        for key in ["env", "headers"] {
            match settings.get_mut(key) {
                Some(Value::Object(values)) => {
                    for value in values.values_mut() {
                        *value = json!(SET_ME);
                    }
                }
                // Not a set of names and values, so nothing in it can be told apart
                // from a secret: none of it is shared.
                Some(other) if truthy(other) => *other = json!(SET_ME),
                _ => {}
            }
        }
    }
    Ok(c)
}

/// The settings with `{HOME}` filled in for this machine.
pub fn localise(ctx: &Ctx, cfg: &Value) -> Res<Value> {
    swap(cfg, HOME_TOKEN, &pyjson::escaped(&ctx.home_text()))
}

/// Python's idea of a value that counts as true.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(_) => !pyjson::eq(v, &json!(0)),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

/// The `env` and `headers` entries of a server that still need a value from the user.
pub fn needs_values(cfg: &Value) -> Vec<String> {
    let mut needed = Vec::new();
    for key in ["env", "headers"] {
        if let Some(Value::Object(values)) = cfg.get(key) {
            for (name, value) in values {
                if value.as_str() == Some(SET_ME) {
                    needed.push(format!("{key}.{name}"));
                }
            }
        }
    }
    needed
}

/// The uv program: on the PATH, or where its installer puts it.
pub fn find_uv(ctx: &Ctx) -> Option<PathBuf> {
    which("uv").or_else(|| {
        ["uv.exe", "uv"]
            .iter()
            .map(|name| ctx.home.join(".local").join("bin").join(name))
            .find(|p| p.is_file())
    })
}

/// The first program called `name` in the folders of `PATH`. The working folder is not
/// searched, so a program lying in it is never run by accident.
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let endings = endings();
    for dir in std::env::split_paths(&path).filter(|d| !d.as_os_str().is_empty()) {
        for ending in &endings {
            let candidate = dir.join(format!("{name}{ending}"));
            if is_program(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn endings() -> Vec<String> {
    let listed = std::env::var("PATHEXT").ok().filter(|e| !e.is_empty());
    let listed = listed.unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string());
    listed
        .split(';')
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(not(windows))]
fn endings() -> Vec<String> {
    vec![String::new()]
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

/// The names of the installed uv tools, or `None` when uv is missing or will not run.
pub fn uv_tools(ctx: &Ctx) -> Option<Vec<String>> {
    let uv = find_uv(ctx)?;
    let out = proc::run(
        uv.as_os_str(),
        &["tool", "list"],
        None,
        Duration::from_secs(60),
    )
    .ok()?;
    Some(parse_tool_list(&out.stdout))
}

/// `uv tool list` prints a line per tool, `name v1.2.3`, each followed by its programs
/// as `- program` lines.
fn parse_tool_list(text: &str) -> Vec<String> {
    if text.contains("No tools installed") {
        return Vec::new();
    }
    let mut names: Vec<String> = pyjson::splitlines(text)
        .into_iter()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('-') && !l.starts_with(' '))
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Install one uv tool. The error is the reason it failed, ready to report.
pub fn uv_install(uv: &OsStr, tool: &str) -> Result<(), String> {
    let out = proc::run(
        uv,
        &["tool", "install", tool],
        None,
        Duration::from_secs(900),
    )?;
    if out.ok() {
        return Ok(());
    }
    let message = out.stderr.trim();
    let tail: String = message
        .chars()
        .skip(message.chars().count().saturating_sub(300))
        .collect();
    Err(tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(home: &str) -> Ctx {
        Ctx::at(PathBuf::from(home))
    }

    #[test]
    fn portable_templates_the_home_path_and_blanks_secrets() {
        let c = ctx("/home/me");
        let cfg = json!({
            "type": "stdio",
            "command": "/home/me/bin/tool",
            "args": ["--root", "/home/me/data", "--flag"],
            "env": {"API_TOKEN": "s3cr3t", "MODE": "prod"},
            "headers": {"Authorization": "Bearer abc"},
        });
        let out = portable(&c, &cfg).unwrap();
        assert_eq!(
            out,
            json!({
                "type": "stdio",
                "command": "{HOME}/bin/tool",
                "args": ["--root", "{HOME}/data", "--flag"],
                "env": {"API_TOKEN": "<SET_ME>", "MODE": "<SET_ME>"},
                "headers": {"Authorization": "<SET_ME>"},
            })
        );
        assert_eq!(
            localise(&c, &out).unwrap()["command"],
            json!("/home/me/bin/tool")
        );
        assert_eq!(
            localise(&c, &out).unwrap()["env"]["API_TOKEN"],
            json!("<SET_ME>")
        );
    }

    #[test]
    fn portable_handles_a_windows_home_with_backslashes() {
        let c = ctx("C:\\Users\\O'Brien");
        let cfg =
            json!({"command": "C:\\Users\\O'Brien\\bin\\tool.exe", "args": ["C:\\Users\\Other"]});
        let out = portable(&c, &cfg).unwrap();
        assert_eq!(
            out,
            json!({"command": "{HOME}\\bin\\tool.exe", "args": ["C:\\Users\\Other"]})
        );
        assert_eq!(localise(&c, &out).unwrap(), cfg);
    }

    #[test]
    fn portable_handles_a_home_outside_ascii() {
        let c = ctx("/home/jos\u{e9}");
        let cfg = json!({"command": "/home/jos\u{e9}/bin/x"});
        assert_eq!(
            portable(&c, &cfg).unwrap(),
            json!({"command": "{HOME}/bin/x"})
        );
    }

    #[test]
    fn empty_env_stays_and_missing_headers_stay_missing() {
        let out = portable(
            &ctx("/h"),
            &json!({"command": "npx", "args": ["x"], "env": {}}),
        )
        .unwrap();
        assert_eq!(out, json!({"command": "npx", "args": ["x"], "env": {}}));
    }

    #[test]
    fn env_that_is_not_names_and_values_is_never_shared() {
        let out = portable(
            &ctx("/h"),
            &json!({"env": ["TOKEN=abc"], "headers": "Bearer abc"}),
        )
        .unwrap();
        assert_eq!(out, json!({"env": "<SET_ME>", "headers": "<SET_ME>"}));
        let out = portable(&ctx("/h"), &json!({"env": [], "headers": null})).unwrap();
        assert_eq!(out, json!({"env": [], "headers": null}));
    }

    #[test]
    fn needs_values_lists_env_then_headers() {
        let cfg = json!({
            "env": {"TOKEN": "<SET_ME>", "REGION": "<SET_ME>", "MODE": "prod"},
            "headers": {"Authorization": "<SET_ME>"},
        });
        assert_eq!(
            needs_values(&cfg),
            ["env.TOKEN", "env.REGION", "headers.Authorization"]
        );
        assert!(needs_values(&json!({"command": "npx"})).is_empty());
    }

    #[test]
    fn tool_list_is_parsed_like_the_python_tool_does() {
        assert_eq!(
            parse_tool_list("ruff v0.1.0\n- ruff\nblack v23.1\n- black\n- blackd\n"),
            ["black", "ruff"]
        );
        assert!(parse_tool_list("No tools installed\n").is_empty());
        assert!(parse_tool_list("\n").is_empty());
        assert_eq!(parse_tool_list("a 1\r\n    - x\r\na 2\r\n"), ["a"]);
    }
}
