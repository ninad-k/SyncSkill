# The Rust version

`rust/` holds claude-sync as a single program called `syncskill`. It does what `sync.py` and `scheduler.py` do: the same commands and flags, the same JSON printed, the same files read and written. A machine can use either one, and machines that use different ones can share one folder.

It needs no Python, and it starts almost at once: on the Linux machine where both were timed, in under a millisecond where Python took about 45. Comparing 40 skills with 1,000 files took 60 milliseconds where Python took 95, so the syncing itself is not much faster.

The Python tool stays the reference. If you are happy with it, there is nothing to change.

## Install

You need Rust 1.88 or newer ([rustup.rs](https://rustup.rs)). Then:

```bash
cargo install --locked --git https://github.com/ninad-k/SyncSkill syncskill
```

That builds two programs into `~/.cargo/bin`, which rustup puts on your `PATH`: `syncskill`, and `syncskillw`, which the Windows schedule uses. From a clone of the repository, `cargo install --locked --path rust` does the same. `--locked` builds with the versions of the crates that the tests ran with.

Do not run `cargo install claude-sync`. That name on crates.io belongs to an unrelated program, which is why this one is called `syncskill`.

Without Rust, you can take a program that GitHub built: open the latest run of the **Rust** workflow on `main` under the repository's Actions tab and download `syncskill-x86_64-pc-windows-msvc` (Windows), `syncskill-aarch64-apple-darwin` (a Mac with Apple silicon) or `syncskill-x86_64-unknown-linux-musl` (Linux). GitHub keeps them for 90 days, and you have to be signed in. Unpack both programs into one folder on your `PATH`, and on macOS and Linux make them runnable with `chmod +x syncskill syncskillw`. They are not signed, so Windows and macOS may warn about them or refuse to open them. A program you build yourself has no such trouble.

Keep the program outside `~/.claude/skills`. That folder is synced to your other machines, and a program built for one system is no use on another.

### Keeping it up to date

The skill folder reaches your other machines through the sync itself. The program does not: each machine has the one you installed there. When a new version of the skill changes what the tool does (the changelog says so), run the install command again on each machine. `syncskill --version` shows which one a machine has. A machine that is behind does no harm to the others: at worst it sees a skill as changed that is not, and a skill that differs on the two sides is listed as a conflict for you to settle.

## Use

Wherever these docs say `python sync.py <command>`, `syncskill <command>` does the same:

```bash
syncskill plan
syncskill apply --push all --pull all
syncskill manifest --plugins a,b --connectors "Notion,Gmail"
syncskill status
syncskill schedule install --every 4
```

`/claude-sync` in Claude Code uses `syncskill` when it is installed and `sync.py` when it is not.

## The schedule

`syncskill schedule install` schedules `syncskill auto` where the Python tool schedules `python -I sync.py auto`. The task name, the LaunchAgent label and the crontab tag are the same, so installing with one tool replaces a schedule made with the other, and either tool can show or remove it.

On Windows the scheduled program is `syncskillw.exe`, found beside `syncskill.exe`. It is the same program built without a console, so no window opens when it runs, and it starts `uv` without one too.

The schedule records the program's full path. If you move or reinstall it, run `schedule install` again.

## Moving a machine to it

1. Install `syncskill`.
2. Run `syncskill schedule install`, with the `--every` and `--dir` you used before, so the scheduled run uses it too.

Nothing else moves. The state file, the lock, the manifest, the backups and each machine's `last-run.json` and `sync.log` are the same files in the same format. To go back, run `python sync.py schedule install` again.

## What is the same

- **The hash of a skill.** A skill synced by one tool is `identical` to the other, and the state file one writes is the state file the other reads.
- **What is skipped, and how links are treated.** See [how-it-works.md](how-it-works.md).
- **Every file written**: sorted keys, two-space indent, everything outside ASCII escaped, the line ends of the system it runs on.
- **What is printed**: the same JSON, with the keys in the same order and the same line ends.
- **The exit status**: 0 when the command worked, 1 when it failed (the reason is on stderr, or for `auto` in the status it prints), 2 when the command line was wrong.
- **What the scheduler is given**: the same PowerShell, the same plist and the same crontab lines, apart from the program they run.

This is checked, not assumed. `tests/test_parity.py` does the same steps with both tools, in two copies of a small home folder and shared folder, and after every run compares what was printed, the exit status and every file: content, modified time, permissions and whether it is a link. It covers each command, links, junctions on Windows, a stand-in for `uv`, and random histories of edits on both sides. `tests/golden` holds the text given to each scheduler, and both tools are tested against it. `rust/tests` runs the program on its own. All of it runs on Ubuntu, Windows and macOS for every pull request.

## What differs

- **Messages for system errors.** A message the tool itself gives (`no local skill named x`) is word for word the same. When the system refuses something (a file that cannot be read), the wording is Rust's, and where Python would stop with a traceback, `syncskill` prints one line. Messages are written as UTF-8. Python on Windows writes them in the system's code page.
- **`--help` and command-line errors** are worded differently.
- **Finding uv.** `syncskill` looks in the folders of `PATH` and then in `~/.local/bin`. On Windows, Python also looks in the folder the command is run from.
- **Copied files** keep their modified time and permissions. Python on Linux also copies extended attributes, and on macOS file flags. `syncskill` does not.
- **A read-only file that has to be replaced, on Windows.** `syncskill` replaces it like any other file, after the backup. Python stops there with an error, part of the way through the copy.
- **`env` or `headers` that is not a set of names and values.** Claude Code does not write such an MCP server, but if one is there, `syncskill` shares `<SET_ME>` in place of the whole value. Python turns each item of it into a name.
- **File names that are not valid Unicode** (possible on Linux). `syncskill` copies such a file inside a skill and passes over a skill folder with such a name. Python stops with an error.
- **A file holding `NaN` or `Infinity`.** These are not JSON. Python reads them anyway. `syncskill` treats the file as it treats any file that is not JSON, as one it cannot read.
- **A shared folder path with unusual letters, on Windows.** Each tool lower-cases the path to find its entry in the state file. They agree for ASCII and for ordinary accented letters. Where they do not, the first sync after a switch reports skills that differ on the two sides as conflicts for you to settle.

## Building and testing

```bash
cd rust
cargo test                # unit tests, and tests that run the program
cargo clippy --all-targets -- -D warnings
cargo fmt --check

cargo build --release
SYNCSKILL_BIN=target/release/syncskill python -m unittest discover -s ../tests -p "test_parity.py" -v
```

The code is in `rust/src`, one module for each part of `sync.py`:

| Module | What it holds |
|---|---|
| `tree` | What is skipped, the hash of a skill folder, and the copy with its link rules |
| `sync` | `plan`, `apply` and `manifest` |
| `auto` | The unattended run, the lock, the log and backup pruning |
| `schedule` | Task Scheduler, launchd and cron |
| `mcp` | MCP servers and uv tools |
| `store` | The state file and the manifest |
| `pyjson` | JSON text exactly as Python writes it |
| `paths`, `clock`, `env`, `proc` | Paths, times, the home folder and running other programs |
| `cli` | The command line |

It uses five crates: `clap` for the command line, `serde_json` for JSON, `sha2` for the hash, `chrono` for local time and `gethostname` for the machine's name. Those bring in about thirty more, and `rust/Cargo.lock` lists every one with its version. The program's own code has no `unsafe` in it.
