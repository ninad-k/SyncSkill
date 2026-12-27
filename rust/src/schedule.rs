//! Run `syncskill auto` on a schedule: Windows Task Scheduler, macOS launchd or cron.
//!
//! Each one runs the sync at login and every N hours, as the current user, with no admin
//! rights. Installing replaces an existing schedule, and removing one that is not there
//! does nothing. The names are the ones `scheduler.py` uses, so either tool can replace
//! or remove a schedule the other installed.
//!
//! The builders (`windows_script`, `launchd_plist`, `cron_lines`) only make text, so
//! they can be tested on any system.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::env::user_home;
use crate::paths::text;
use crate::{At, Res, proc};

const TASK_NAME: &str = "ClaudeSync";
const LAUNCHD_LABEL: &str = "com.claude-sync.auto";
const CRON_MARKER: &str = "# claude-sync";

/// The command the schedule runs: this program, with `auto`.
fn command(program: &Path, sync_dir: Option<&Path>) -> Vec<String> {
    let mut args = vec![text(program), "auto".to_string()];
    if let Some(dir) = sync_dir {
        args.extend(["--dir".to_string(), text(dir)]);
    }
    args
}

/// The program to schedule: this one or, on Windows, `syncskillw.exe` beside it, which
/// is the same program without a console window.
fn program() -> Res<PathBuf> {
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot find this program's own path: {e}"))?;
    if cfg!(windows) {
        let quiet = exe.with_file_name("syncskillw.exe");
        if quiet.is_file() {
            return Ok(quiet);
        }
    }
    Ok(exe)
}

// ---------- Windows ----------

/// A PowerShell string in single quotes.
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Arguments as one command line, with double quotes around those that need them.
fn win_args(args: &[String]) -> String {
    let quoted: Vec<String> = args
        .iter()
        .map(|a| {
            if a.contains(' ') || a.is_empty() {
                format!("\"{a}\"")
            } else {
                a.clone()
            }
        })
        .collect();
    quoted.join(" ")
}

/// The PowerShell script that registers the task. It prints which triggers it got.
fn windows_script(args: &[String], hours: i64) -> String {
    let exe = ps_quote(&args[0]);
    let rest = ps_quote(&win_args(&args[1..]));
    let task = ps_quote(TASK_NAME);
    format!(
        r#"$ErrorActionPreference = 'Stop'
$a = New-ScheduledTaskAction -Execute {exe} -Argument {rest}
$every = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(5) -RepetitionInterval (New-TimeSpan -Hours {hours})
$s = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 30) -MultipleInstances IgnoreNew
$d = 'Syncs Claude Code skills, MCP servers and tools between machines (claude-sync).'
try {{
  $logon = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
  Register-ScheduledTask -TaskName {task} -Action $a -Trigger @($logon, $every) -Settings $s -Description $d -Force | Out-Null
  'logon+interval'
}} catch {{
  Register-ScheduledTask -TaskName {task} -Action $a -Trigger $every -Settings $s -Description $d -Force | Out-Null
  'interval'
}}"#
    )
}

/// The PowerShell script that unregisters the task if there is one.
///
/// It has to look first. Unregistering a task that is not there makes PowerShell exit
/// with status 1 even when the error itself is silenced, and that would be reported as a
/// failure.
fn windows_remove_script() -> String {
    let task = ps_quote(TASK_NAME);
    format!(
        r#"$ErrorActionPreference = 'Stop'
if (Get-ScheduledTask -TaskName {task} -ErrorAction SilentlyContinue) {{
  Unregister-ScheduledTask -TaskName {task} -Confirm:$false
}}
exit 0"#
    )
}

fn windows_show_script() -> String {
    let task = ps_quote(TASK_NAME);
    format!(
        r#"
$t = Get-ScheduledTask -TaskName {task} -ErrorAction SilentlyContinue
if (-not $t) {{ 'none'; exit }}
$i = $t | Get-ScheduledTaskInfo
[pscustomobject]@{{ state = "$($t.State)"; last_run = "$($i.LastRunTime)"; last_result = $i.LastTaskResult;
  next_run = "$($i.NextRunTime)"; command = "$($t.Actions[0].Execute) $($t.Actions[0].Arguments)" }} | ConvertTo-Json
"#
    )
}

/// Standard base64, with padding.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A script in the form PowerShell's `-EncodedCommand` takes: base64 of UTF-16.
fn encoded(script: &str) -> String {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64(&utf16)
}

/// Run a PowerShell script and return what it printed.
fn powershell(script: &str) -> Res<String> {
    let args = [
        "-NoProfile",
        "-NonInteractive",
        "-EncodedCommand",
        &encoded(script),
    ];
    let out = proc::run(
        OsStr::new("powershell"),
        &args,
        None,
        Duration::from_secs(120),
    )
    .map_err(|e| format!("PowerShell failed: {e}"))?;
    if !out.ok() {
        let message = out.stderr.trim();
        let tail: String = message
            .chars()
            .skip(message.chars().count().saturating_sub(500))
            .collect();
        return Err(format!("PowerShell failed: {tail}"));
    }
    Ok(out.stdout.trim().to_string())
}

// ---------- macOS ----------

fn launchd_path() -> Res<PathBuf> {
    let home = user_home().ok_or("cannot find your home folder")?;
    Ok(home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist")))
}

/// Text inside an XML element.
fn xml(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The LaunchAgent, as Python's `plistlib` writes it.
fn launchd_plist(args: &[String], hours: i64) -> String {
    let arguments: String = args
        .iter()
        .map(|a| format!("\t\t<string>{}</string>\n", xml(a)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LAUNCHD_LABEL}</string>
	<key>ProcessType</key>
	<string>Background</string>
	<key>ProgramArguments</key>
	<array>
{arguments}	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>StandardErrorPath</key>
	<string>/dev/null</string>
	<key>StandardOutPath</key>
	<string>/dev/null</string>
	<key>StartInterval</key>
	<integer>{}</integer>
</dict>
</plist>
"#,
        hours * 3600
    )
}

fn launchctl(args: &[&str]) -> Res<proc::Output> {
    proc::run(OsStr::new("launchctl"), args, None, Duration::from_secs(60))
        .map_err(|e| format!("launchctl failed: {e}"))
}

// ---------- Linux and other Unix ----------

/// One argument as a POSIX shell reads it back unchanged.
fn sh_quote(s: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if s.is_empty() {
        "''".to_string()
    } else if s.chars().all(safe) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

/// The two crontab lines: at boot, and every N hours.
fn cron_lines(args: &[String], hours: i64) -> Vec<String> {
    let quoted: Vec<String> = args.iter().map(|a| sh_quote(a)).collect();
    let cmd = format!("{} >/dev/null 2>&1", quoted.join(" "));
    let when = if hours < 24 {
        format!("0 */{hours} * * *")
    } else {
        format!("0 0 */{} * *", (hours / 24).max(1))
    };
    vec![
        format!("@reboot {cmd} {CRON_MARKER}"),
        format!("{when} {cmd} {CRON_MARKER}"),
    ]
}

fn crontab_read() -> Res<Vec<String>> {
    let out = proc::run(
        OsStr::new("crontab"),
        &["-l"],
        None,
        Duration::from_secs(60),
    )
    .map_err(|e| format!("crontab failed: {e}"))?;
    if !out.ok() {
        return Ok(Vec::new()); // no crontab yet
    }
    Ok(crate::pyjson::splitlines(&out.stdout)
        .into_iter()
        .map(str::to_string)
        .collect())
}

fn crontab_write(lines: &[String]) -> Res<()> {
    let input = lines.join("\n") + "\n";
    let out = proc::run(
        OsStr::new("crontab"),
        &["-"],
        Some(&input),
        Duration::from_secs(60),
    )
    .map_err(|e| format!("crontab failed: {e}"))?;
    if !out.ok() {
        return Err(format!("crontab failed: {}", out.stderr.trim()));
    }
    Ok(())
}

fn without_ours(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .filter(|l| !l.contains(CRON_MARKER))
        .collect()
}

// ---------- the three commands ----------

enum System {
    Windows,
    Mac,
    Cron,
}

fn system() -> System {
    if cfg!(windows) {
        System::Windows
    } else if cfg!(target_os = "macos") {
        System::Mac
    } else {
        System::Cron
    }
}

/// Install the schedule, replacing an existing one. `sync_dir` is passed on to the
/// scheduled run only when the user named a folder; otherwise each run finds it.
pub fn install(sync_dir: Option<&Path>, hours: i64) -> Res<Value> {
    if hours < 1 {
        return Err("--every must be at least 1 hour".into());
    }
    let args = command(&program()?, sync_dir);
    match system() {
        System::Windows => {
            let triggers = if powershell(&windows_script(&args, hours))? == "logon+interval" {
                format!("at login and every {hours} hours")
            } else {
                format!(
                    "every {hours} hours (login trigger not permitted, missed runs start when possible)"
                )
            };
            Ok(json!({
                "installed": "Windows Task Scheduler",
                "task": TASK_NAME,
                "triggers": triggers,
                "command": args,
            }))
        }
        System::Mac => {
            let path = launchd_path()?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).at("create the folder", parent)?;
            }
            let path_text = text(&path);
            let _ = launchctl(&["unload", &path_text]);
            fs::write(&path, launchd_plist(&args, hours)).at("write", &path)?;
            let loaded = launchctl(&["load", "-w", &path_text])?;
            if !loaded.ok() {
                return Err(format!("launchctl failed: {}", loaded.stderr.trim()));
            }
            Ok(json!({
                "installed": "launchd",
                "plist": path_text,
                "triggers": format!("at login and every {hours} hours"),
                "command": args,
            }))
        }
        System::Cron => {
            let mut lines = without_ours(crontab_read()?);
            lines.extend(cron_lines(&args, hours));
            crontab_write(&lines)?;
            Ok(json!({
                "installed": "cron",
                "triggers": format!("at boot and every {hours} hours"),
                "command": args,
            }))
        }
    }
}

/// Remove the schedule. Does nothing if there is none.
pub fn remove() -> Res<Value> {
    match system() {
        System::Windows => {
            powershell(&windows_remove_script())?;
            Ok(json!({"removed": "Windows Task Scheduler", "task": TASK_NAME}))
        }
        System::Mac => {
            let path = launchd_path()?;
            let _ = launchctl(&["unload", &text(&path)]);
            if path.exists() {
                fs::remove_file(&path).at("remove", &path)?;
            }
            Ok(json!({"removed": "launchd", "plist": text(&path)}))
        }
        System::Cron => {
            crontab_write(&without_ours(crontab_read()?))?;
            Ok(json!({"removed": "cron"}))
        }
    }
}

/// Whether the schedule is installed and, on Windows, when it last ran.
pub fn show() -> Res<Value> {
    match system() {
        System::Windows => {
            let out = powershell(&windows_show_script())?;
            if out == "none" {
                return Ok(json!({"scheduled": false}));
            }
            let details: Map<String, Value> = serde_json::from_str(&out)
                .map_err(|e| format!("cannot read the task's details: {e}"))?;
            let mut shown = Map::new();
            shown.insert("scheduled".into(), json!(true));
            shown.extend(details);
            Ok(Value::Object(shown))
        }
        System::Mac => {
            let listed = launchctl(&["list", LAUNCHD_LABEL])?;
            Ok(json!({"scheduled": listed.ok(), "plist": text(&launchd_path()?)}))
        }
        System::Cron => {
            let lines: Vec<String> = crontab_read()?
                .into_iter()
                .filter(|l| l.contains(CRON_MARKER))
                .collect();
            Ok(json!({"scheduled": !lines.is_empty(), "cron": lines}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn command_adds_the_folder_only_when_given() {
        assert_eq!(
            command(Path::new("/bin/syncskill"), None),
            ["/bin/syncskill", "auto"]
        );
        assert_eq!(
            command(Path::new("/bin/syncskill"), Some(Path::new("/shared"))),
            ["/bin/syncskill", "auto", "--dir", "/shared"]
        );
    }

    #[test]
    fn windows_script_names_the_task_program_and_interval() {
        let s = windows_script(&args(&["C:\\Tools\\syncskillw.exe", "auto"]), 4);
        assert!(s.contains("-TaskName 'ClaudeSync'"));
        assert!(s.contains("-Execute 'C:\\Tools\\syncskillw.exe' -Argument 'auto'"));
        assert!(s.contains("-RepetitionInterval (New-TimeSpan -Hours 4)"));
        assert!(s.contains("-User \"$env:USERDOMAIN\\$env:USERNAME\""));
        assert!(s.contains("-Trigger @($logon, $every)"));
        assert!(s.contains("-Trigger $every "));
        for flag in [
            "-StartWhenAvailable",
            "-AllowStartIfOnBatteries",
            "-DontStopIfGoingOnBatteries",
            "-MultipleInstances IgnoreNew",
            "-Force",
        ] {
            assert!(s.contains(flag), "{flag}");
        }
        assert!(s.starts_with("$ErrorActionPreference = 'Stop'\n"));
        assert!(s.ends_with("  'interval'\n}"));
    }

    #[test]
    fn windows_arguments_are_quoted() {
        let s = windows_script(
            &args(&[
                "C:\\Users\\O'Brien\\syncskillw.exe",
                "auto",
                "--dir",
                "D:\\One Drive\\O'Brien",
            ]),
            12,
        );
        assert!(s.contains("-Execute 'C:\\Users\\O''Brien\\syncskillw.exe'"));
        assert!(s.contains("-Argument 'auto --dir \"D:\\One Drive\\O''Brien\"'"));
        assert!(!s.contains("O'Brien"));
        assert_eq!(win_args(&args(&["a", "b c", ""])), "a \"b c\" \"\"");
        assert_eq!(ps_quote("it's"), "'it''s'");
    }

    #[test]
    fn remove_and_show_scripts_name_the_task() {
        // The task is looked for first: unregistering one that is not there would make
        // PowerShell exit with status 1, and removing nothing has to succeed.
        assert_eq!(
            windows_remove_script(),
            "$ErrorActionPreference = 'Stop'\n\
             if (Get-ScheduledTask -TaskName 'ClaudeSync' -ErrorAction SilentlyContinue) {\n  \
             Unregister-ScheduledTask -TaskName 'ClaudeSync' -Confirm:$false\n\
             }\n\
             exit 0"
        );
        let show = windows_show_script();
        assert!(show.starts_with(
            "\n$t = Get-ScheduledTask -TaskName 'ClaudeSync' -ErrorAction SilentlyContinue\n"
        ));
        assert!(show.contains("if (-not $t) { 'none'; exit }"));
        assert!(show.ends_with("| ConvertTo-Json\n"));
    }

    #[test]
    fn base64_matches_the_standard() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xfe]), "+//+");
        assert_eq!(encoded("Get-Date 'x'"), "RwBlAHQALQBEAGEAdABlACAAJwB4ACcA");
    }

    #[test]
    fn plist_runs_at_load_and_every_n_hours() {
        let p = launchd_plist(
            &args(&[
                "/usr/local/bin/syncskill",
                "auto",
                "--dir",
                "/Users/me/My <Sync> & Co",
            ]),
            2,
        );
        assert!(
            p.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC")
        );
        assert!(p.contains("\t<key>Label</key>\n\t<string>com.claude-sync.auto</string>\n"));
        assert!(p.contains("\t<key>RunAtLoad</key>\n\t<true/>\n"));
        assert!(p.contains("\t<key>StartInterval</key>\n\t<integer>7200</integer>\n"));
        assert!(
            p.contains("\t\t<string>/Users/me/My &lt;Sync&gt; &amp; Co</string>\n\t</array>\n")
        );
        assert!(p.ends_with("</dict>\n</plist>\n"));
    }

    #[test]
    fn cron_lines_are_tagged_quoted_and_quiet() {
        let a = args(&[
            "/usr/bin/syncskill",
            "auto",
            "--dir",
            "/mnt/one drive/Claude's",
        ]);
        let lines = cron_lines(&a, 4);
        let cmd = "/usr/bin/syncskill auto --dir '/mnt/one drive/Claude'\"'\"'s' >/dev/null 2>&1";
        assert_eq!(
            lines,
            [
                format!("@reboot {cmd} # claude-sync"),
                format!("0 */4 * * * {cmd} # claude-sync")
            ]
        );
        assert!(cron_lines(&a, 6)[1].starts_with("0 */6 * * * "));
        assert!(cron_lines(&a, 24)[1].starts_with("0 0 */1 * * "));
        assert!(cron_lines(&a, 48)[1].starts_with("0 0 */2 * * "));
        assert!(cron_lines(&a, 47)[1].starts_with("0 0 */1 * * "));
    }

    #[test]
    fn shell_quoting_matches_pythons_shlex() {
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("a-b_c.d/e:f,g@h%i+j=k"), "a-b_c.d/e:f,g@h%i+j=k");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(sh_quote("caf\u{e9}"), "'caf\u{e9}'");
        assert_eq!(sh_quote("$HOME"), "'$HOME'");
    }

    #[test]
    fn only_our_cron_lines_are_dropped() {
        let lines = args(&[
            "MAILTO=me",
            "5 4 * * * backup.sh",
            "@reboot old # claude-sync",
            "0 */1 * * * old # claude-sync",
        ]);
        assert_eq!(without_ours(lines), ["MAILTO=me", "5 4 * * * backup.sh"]);
    }

    /// `tests/golden` in the repository holds what `scheduler.py` builds for a few fixed
    /// inputs; `tests/test_golden.py` keeps those files true to the Python code. Building
    /// the same text here keeps the two tools interchangeable on every system.
    mod golden {
        use super::*;

        fn folder() -> PathBuf {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("tests")
                .join("golden")
        }

        fn file(name: &Value) -> String {
            let path = folder().join(name.as_str().unwrap());
            let text =
                fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            text.replace("\r\n", "\n") // git may check the files out with CRLF
        }

        fn cases(kind: &str) -> Vec<Value> {
            let all: Value = serde_json::from_str(&file(&json!("cases.json"))).unwrap();
            match &all[kind] {
                Value::Array(cases) => cases.clone(),
                one => vec![one.clone()],
            }
        }

        fn inputs(case: &Value) -> (Vec<String>, i64) {
            let args = case["args"].as_array().unwrap();
            let args = args
                .iter()
                .map(|a| a.as_str().unwrap().to_string())
                .collect();
            (args, case["hours"].as_i64().unwrap())
        }

        #[test]
        fn windows_task() {
            for case in cases("windows") {
                let (args, hours) = inputs(&case);
                assert_eq!(
                    windows_script(&args, hours),
                    file(&case["file"]),
                    "{}",
                    case["file"]
                );
            }
        }

        #[test]
        fn windows_remove_and_show() {
            assert_eq!(windows_remove_script(), file(&cases("windows_remove")[0]));
            assert_eq!(windows_show_script(), file(&cases("windows_show")[0]));
        }

        #[test]
        fn launchd_agent() {
            for case in cases("launchd") {
                let (args, hours) = inputs(&case);
                assert_eq!(
                    launchd_plist(&args, hours),
                    file(&case["file"]),
                    "{}",
                    case["file"]
                );
            }
        }

        #[test]
        fn crontab_lines() {
            for case in cases("cron") {
                let (args, hours) = inputs(&case);
                let lines = cron_lines(&args, hours).join("\n") + "\n";
                assert_eq!(lines, file(&case["file"]), "{}", case["file"]);
            }
        }

        #[test]
        fn encoded_command() {
            for case in cases("encoded") {
                let script = case["script"].as_str().unwrap();
                assert_eq!(
                    encoded(script),
                    case["base64"].as_str().unwrap(),
                    "{script:?}"
                );
            }
        }
    }

    #[test]
    fn install_rejects_less_than_one_hour() {
        for hours in [0, -3] {
            assert_eq!(
                install(None, hours).unwrap_err(),
                "--every must be at least 1 hour"
            );
        }
    }
}
