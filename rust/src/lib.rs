//! syncskill keeps a Claude Code setup in step between machines through a shared folder.
//!
//! This is claude-sync, the tool in `skills/claude-sync/sync.py` and `scheduler.py`, as one
//! program with no Python needed. It reads and writes the
//! same files in the same format, and prints the same JSON, so some machines can run the
//! Python tool and others this one against the same shared folder. Where the Python code
//! decides something (what is skipped, how a folder is hashed, how a link is treated), this
//! code decides it the same way. `tests/test_parity.py` in the repository runs both and
//! compares them.

#![forbid(unsafe_code)]

pub mod auto;
pub mod cli;
pub mod clock;
pub mod env;
pub mod mcp;
pub mod paths;
pub mod proc;
pub mod pyjson;
pub mod schedule;
pub mod store;
pub mod sync;
pub mod tree;

use std::io;
use std::path::Path;

/// An error to show the user. `main` prints it to stderr and exits with status 1.
pub type Res<T> = Result<T, String>;

/// Adds what was being done, and to which path, to an I/O error.
pub trait At<T> {
    fn at(self, doing: &str, path: &Path) -> Res<T>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, doing: &str, path: &Path) -> Res<T> {
        self.map_err(|e| format!("cannot {doing} {}: {e}", path.display()))
    }
}
