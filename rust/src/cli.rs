//! The command line. It takes the same words and flags as `sync.py`, so anything that
//! runs one can run the other.

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use serde_json::{Value, json};

use crate::env::{Ctx, default_dir};
use crate::paths::{abspath, text};
use crate::store::NEWLINE;
use crate::{Res, auto, pyjson, schedule, sync};

/// Sync a Claude Code setup between machines through a shared folder.
///
/// Skills in ~/.claude/skills, user-scope MCP servers and uv tools are synced through a
/// folder every machine can see (ClaudeSync inside OneDrive by default). Every command
/// prints JSON.
///
/// Nothing is ever deleted. A skill that gets overwritten is backed up first to
/// <sync dir>/.backup/<timestamp>/<local|remote>/<name>.
#[derive(Parser)]
#[command(
    name = "syncskill",
    version,
    args_override_self = true,
    infer_long_args = true
)]
pub struct Cli {
    #[arg(value_enum)]
    command: Command,

    /// For schedule
    #[arg(value_enum)]
    action: Option<Action>,

    /// Sync folder (default: CLAUDE_SYNC_DIR, else ClaudeSync inside OneDrive)
    #[arg(long, value_name = "PATH")]
    dir: Option<OsString>,

    /// Skills to copy to the sync folder: names, or all
    #[arg(long, value_name = "NAMES")]
    push: Option<String>,

    /// Skills to copy from the sync folder: names, or all
    #[arg(long, value_name = "NAMES")]
    pull: Option<String>,

    /// Account plugins visible on this machine
    #[arg(long, value_name = "NAMES")]
    plugins: Option<String>,

    /// Connectors visible on this machine
    #[arg(long, value_name = "NAMES")]
    connectors: Option<String>,

    /// Schedule interval in hours
    #[arg(
        long,
        value_name = "HOURS",
        default_value_t = 4,
        allow_negative_numbers = true
    )]
    every: i64,
}

#[derive(Clone, Copy, ValueEnum)]
enum Command {
    /// What differs, as JSON (changes nothing)
    Plan,
    /// Copy skills: --push to the sync folder, --pull from it
    Apply,
    /// Record this machine's MCP servers and uv tools, and any --plugins and --connectors
    Manifest,
    /// Unattended sync, for the scheduler
    Auto,
    /// Last unattended run on every machine
    Status,
    /// install, remove or show the scheduled job
    Schedule,
}

#[derive(Clone, Copy, ValueEnum)]
enum Action {
    Install,
    Remove,
    Show,
}

/// Run one command. Returns what to print and the exit status.
fn run(cli: &Cli) -> Res<(Value, u8)> {
    let ctx = Ctx::from_env()?;
    // An empty --dir counts as none given, as it does for the Python tool.
    let named = cli.dir.clone().filter(|d| !d.is_empty()).map(PathBuf::from);
    let sync_dir = named
        .clone()
        .or_else(|| default_dir(&ctx))
        .ok_or("no OneDrive folder found: pass --dir or set CLAUDE_SYNC_DIR")?;
    let sync_dir = abspath(&sync_dir)?;

    let out = match cli.command {
        Command::Plan => sync::plan(&ctx, &sync_dir, 0.0)?.to_json(),
        Command::Apply => sync::apply(
            &ctx,
            &sync_dir,
            cli.push.as_deref(),
            cli.pull.as_deref(),
            None,
        )?
        .to_json(),
        Command::Manifest => {
            let (path, added) = sync::manifest(
                &ctx,
                &sync_dir,
                cli.plugins.as_deref(),
                cli.connectors.as_deref(),
            )?;
            json!({"manifest": text(&path), "added": added})
        }
        Command::Auto => {
            let status = auto::auto(&ctx, &sync_dir);
            let failed = status.get("error").is_some();
            return Ok((status, u8::from(failed)));
        }
        Command::Status => auto::all_status(&sync_dir),
        Command::Schedule => {
            // The scheduled run is told the folder only if the user named one here.
            let dir = named.is_some().then_some(sync_dir.as_path());
            match cli.action {
                None => return Err("schedule needs install, remove or show".into()),
                Some(Action::Install) => schedule::install(dir, cli.every)?,
                Some(Action::Remove) => schedule::remove()?,
                Some(Action::Show) => schedule::show()?,
            }
        }
    };
    Ok((out, 0))
}

/// Parse the command line, run the command, print its JSON and give the exit status:
/// 0 when it worked, 1 when it failed, 2 when the command line was wrong.
pub fn main() -> ExitCode {
    let cli = Cli::parse();
    // A closed pipe at the other end is not this program's failure.
    match run(&cli) {
        Ok((out, status)) => {
            let _ = std::io::stdout().write_all(printed(&pyjson::pretty(&out)).as_bytes());
            ExitCode::from(status)
        }
        Err(message) => {
            let _ = std::io::stderr().write_all(printed(&message).as_bytes());
            ExitCode::from(1)
        }
    }
}

/// A line as Python's `print` writes it: with the line ends of this system.
fn printed(text: &str) -> String {
    format!("{text}\n").replace('\n', NEWLINE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("syncskill").chain(args.iter().copied()))
    }

    #[test]
    fn output_ends_its_lines_as_this_system_does() {
        let expected = if cfg!(windows) {
            "{\r\n  \"a\": 1\r\n}\r\n"
        } else {
            "{\n  \"a\": 1\n}\n"
        };
        assert_eq!(printed("{\n  \"a\": 1\n}"), expected);
    }

    #[test]
    fn the_command_line_is_well_formed() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn flags_may_come_before_or_after_the_command() {
        let cli = parse(&["--dir", "/x", "apply", "--push=a,b", "--pull", "all"]).unwrap();
        assert_eq!(cli.dir.as_deref(), Some(std::ffi::OsStr::new("/x")));
        assert_eq!(
            (cli.push.as_deref(), cli.pull.as_deref()),
            (Some("a,b"), Some("all"))
        );
        assert_eq!(cli.every, 4);
    }

    #[test]
    fn schedule_takes_an_action_and_an_interval() {
        let cli = parse(&["schedule", "install", "--every", "6"]).unwrap();
        assert!(matches!(
            (cli.command, cli.action),
            (Command::Schedule, Some(Action::Install))
        ));
        assert_eq!(cli.every, 6);
        assert_eq!(
            parse(&["schedule", "install", "--every", "-3"])
                .unwrap()
                .every,
            -3
        );
        assert!(parse(&["schedule", "install", "--every", "0.5"]).is_err());
        assert!(parse(&["schedule"]).unwrap().action.is_none());
    }

    #[test]
    fn a_repeated_flag_takes_the_last_value_and_a_short_form_is_understood() {
        let cli = parse(&["plan", "--dir", "/a", "--dir", "/b", "--conn", "Gmail"]).unwrap();
        assert_eq!(cli.dir.as_deref(), Some(std::ffi::OsStr::new("/b")));
        assert_eq!(cli.connectors.as_deref(), Some("Gmail"));
    }

    #[test]
    fn an_unknown_command_or_flag_is_a_usage_error() {
        for bad in [
            &["frobnicate"][..],
            &["plan", "--nope"],
            &[],
            &["schedule", "sometimes"],
        ] {
            let err = parse(bad).err().expect("should be rejected");
            assert_eq!(err.exit_code(), 2);
        }
    }
}
