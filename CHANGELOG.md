# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- A Rust version of the tool, `syncskill`, in `rust/`: one program with the same commands, output and files as `sync.py`, for machines without Python. `/claude-sync` uses it when it is installed. See [docs/rust.md](docs/rust.md).
- A test that runs `sync.py` and `syncskill` through the same steps and compares what they print and every file they write, and stored copies of the text given to each scheduler, checked against both tools.

### Fixed

- A pull no longer deletes a skill's `.git` folder, `node_modules`, `.venv`, `__pycache__` or `.pyc` files. They went with the rest of the folder and were not in the backup, so a skill that was a git clone lost its history.
- A `.git` file (git submodule or worktree) is skipped by the hash as well as by the copy. It used to make the skill look changed after its first sync, and the second sync removed the file.
- A linked folder inside a skill is hashed the way it is copied. It used to plan a pull right after the first sync, which replaced the link with a copy, and edits made in the linked folder were never pushed.
- A broken link inside one skill no longer makes `plan` fail for every skill.
- A skill folder that is itself a link can be pulled. The pull used to stop with an error.
- A link from a skill into the shared copy of the same skill no longer makes a copy remove the shared files. They were in the backup, but the copy stopped with an error.
- `schedule remove` no longer fails on Windows when no schedule is installed. PowerShell counted the missing task as a failure.

### Changed

- A copy now updates the skill folder in place instead of replacing it, and leaves skipped entries where they are.
- Links are read through but never written through. When a pull has to change what is behind a link, the link is replaced by a real file or folder and listed under `unlinked` in the result of `apply` and `auto`.

## [1.0.0] - 2026-10-12

### Added

- Two-way skill sync with a three-way merge against the last synced version.
- Backups before any overwrite, kept for 30 days.
- User-scope MCP server sync, with secrets stripped and the home path templated.
- uv tool sync.
- Account plugin and connector check.
- Unattended `auto` mode, with per-machine status and log.
- Self-installing schedule for Windows Task Scheduler, launchd and cron.
- Claude Code plugin manifest.
