//! The same program as `syncskill`, built without a console window on Windows.
//!
//! The scheduled run uses it there, so that no window opens every few hours. Elsewhere
//! it behaves exactly like `syncskill`.
#![windows_subsystem = "windows"]

use std::process::ExitCode;

fn main() -> ExitCode {
    syncskill::cli::main()
}
