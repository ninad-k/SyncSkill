# syncskill

claude-sync as a single program. It takes the same commands as `skills/claude-sync/sync.py`, prints the same output and reads and writes the same files, so a machine can use either one.

```bash
cargo install --locked --path .
syncskill plan
```

How to install it, how to move a machine over to it and where it differs from the Python tool are in [docs/rust.md](../docs/rust.md).

## Working on it

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

`sync.py` is the reference. From the repository root, this runs both tools through the same steps and compares what they print and every file they write:

```bash
SYNCSKILL_BIN=rust/target/release/syncskill python -m unittest discover -s tests -p "test_parity.py" -v
```

The rules for changes are in [CONTRIBUTING.md](../CONTRIBUTING.md).
