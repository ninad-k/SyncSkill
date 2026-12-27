# Contributing

Thanks for helping improve claude-sync.

## Running the tests

From the repository root:

```sh
python -m unittest discover -s tests -v
```

CI runs the same command on Ubuntu, Windows and macOS with Python 3.8 and 3.12. A second workflow builds the Rust version on the same three systems, runs its tests and compares it with `sync.py`.

## Ground rules

- **Standard library only.** Do not add third-party dependencies.
- **Python 3.8 compatible.** Avoid syntax and standard library APIs newer than 3.8.
- **Never delete user files.** Overwrites must go through the backup folder first.
- **Never write secret values to the sync folder.** MCP env and header values are replaced with `<SET_ME>` before anything is written.
- **Keep docs in step with behaviour.** If a change alters what the tool does, update the README and `docs/` in the same pull request.
- **Add a changelog entry.** Put it under `## [Unreleased]` in `CHANGELOG.md`.

## The Rust version

`rust/` holds the same tool as one program, `syncskill` (see [docs/rust.md](docs/rust.md)). `sync.py` is the reference, and the two must do the same thing.

```sh
cd rust
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
cd ..
SYNCSKILL_BIN=rust/target/release/syncskill python -m unittest discover -s tests -p "test_parity.py" -v
```

- **Change both.** A change to what `sync.py` or `scheduler.py` does needs the same change in `rust/src`, in the same pull request. `tests/test_parity.py` runs both tools through the same steps and compares what they print and every file they write, so CI fails when they drift apart. Without `SYNCSKILL_BIN` it is skipped.
- **Scheduler text is stored.** `tests/golden/` holds the exact text given to Task Scheduler, launchd and cron, and both tools are tested against it. After a change you mean, rewrite it with `UPDATE_GOLDEN=1 python -m unittest discover -s tests -p "test_golden.py"` and read the diff.
- **Few crates.** The standard-library rule is for the Python tool. The Rust program uses five crates, and a new one needs a good reason.
- **No `unsafe` code.** The crate forbids it.
- **One version.** `rust/Cargo.toml` carries the same version as `.claude-plugin/plugin.json`. A test checks it.

## Pull requests

Fill in the pull request template. Make sure the tests pass, the docs are updated and the changelog entry is in before you ask for review.
