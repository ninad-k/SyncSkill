//! Running another program and collecting what it prints, with a time limit.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// What a finished program left behind. Line ends are `\n`, whatever the program wrote.
pub struct Output {
    /// The exit status, or `None` if a signal ended the program.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

/// Run `program` with `args`, feed it `input` if given, and wait at most `limit`.
///
/// The error is a short reason: the program could not be started, or it ran too long
/// and was stopped.
pub fn run<S: AsRef<OsStr>>(
    program: &OsStr,
    args: &[S],
    input: Option<&str>,
    limit: Duration,
) -> Result<Output, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    no_window(&mut command);
    let mut child = command.spawn().map_err(|e| e.to_string())?;

    // Read both streams while the program runs, so a full pipe cannot stall it.
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let out_reader = thread::spawn(move || read_all(out.as_mut()));
    let err_reader = thread::spawn(move || read_all(err.as_mut()));
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = stdin.write_all(text.as_bytes());
    }

    let deadline = Instant::now() + limit;
    let mut pause = Duration::from_millis(1);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {} seconds", limit.as_secs()));
            }
            None => {
                thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
        }
    };
    Ok(Output {
        code: status.code(),
        stdout: out_reader.join().unwrap_or_default(),
        stderr: err_reader.join().unwrap_or_default(),
    })
}

fn read_all(stream: Option<&mut impl Read>) -> String {
    let mut bytes = Vec::new();
    if let Some(stream) = stream {
        let _ = stream.read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

/// On Windows, keep a console window from opening for the program. The scheduled run
/// has no console of its own, so each program it starts would otherwise flash one up.
#[cfg(windows)]
fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_command: &mut Command) {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str, input: Option<&str>, limit: Duration) -> Result<Output, String> {
        run(OsStr::new("sh"), &["-c", script], input, limit)
    }

    #[test]
    fn collects_both_streams_and_the_exit_status() {
        let out = sh(
            "echo one; echo two >&2; exit 3",
            None,
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(3), "one\n", "two\n")
        );
        assert!(!out.ok());
    }

    #[test]
    fn feeds_input_and_normalises_line_ends() {
        let out = sh(
            "cat; printf 'a\\r\\nb\\rc'",
            Some("in\n"),
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(out.stdout, "in\na\nb\nc");
        assert!(out.ok());
    }

    #[test]
    fn stops_a_program_that_runs_too_long() {
        let started = Instant::now();
        let err = sh("sleep 30", None, Duration::from_millis(300))
            .err()
            .unwrap();
        assert_eq!(err, "timed out after 0 seconds");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error() {
        assert!(
            run(
                OsStr::new("no-such-program-here"),
                &["x"],
                None,
                Duration::from_secs(5)
            )
            .is_err()
        );
    }

    #[test]
    fn output_larger_than_a_pipe_does_not_stall() {
        let out = sh(
            "head -c 300000 /dev/zero | tr '\\0' x",
            None,
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(out.stdout.len(), 300_000);
    }
}
