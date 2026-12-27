//! Times, in this machine's local time, in the formats the files and the output use.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, TimeZone};

/// `time.time()`: seconds since 1970.
pub fn now() -> f64 {
    seconds(SystemTime::now())
}

/// A file time as the number Python's `os.path.getmtime` returns.
pub fn seconds(t: SystemTime) -> f64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as f64 + 1e-9 * d.subsec_nanos() as f64,
        Err(e) => -(e.duration().as_secs() as f64 + 1e-9 * e.duration().subsec_nanos() as f64),
    }
}

fn local(t: f64) -> Option<DateTime<Local>> {
    let whole = t.floor();
    let nanos = (((t - whole) * 1e9) as u32).min(999_999_999);
    Local.timestamp_opt(whole as i64, nanos).single()
}

/// When a skill was last modified, to the minute: `2026-10-12 09:30`.
pub fn stamp(t: f64) -> String {
    local(t)
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// When an unattended run started: `2026-10-12 09:30:05`.
pub fn run_stamp() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// The name of a backup folder: `20261012-093005`.
pub fn backup_stamp() -> String {
    Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// Today's date: `2026-10-12`.
pub fn today() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_has_the_documented_shape() {
        let s = stamp(1_760_000_000.75);
        assert_eq!(s.len(), 16, "{s}");
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[10..11], " ");
        assert_eq!(&s[13..14], ":");
        assert_eq!(run_stamp().len(), 19);
        assert_eq!(backup_stamp().len(), 15);
        assert_eq!(today().len(), 10);
    }

    #[test]
    fn seconds_counts_from_1970_in_both_directions() {
        let after = UNIX_EPOCH + std::time::Duration::new(10, 500_000_000);
        let before = UNIX_EPOCH - std::time::Duration::new(10, 500_000_000);
        assert_eq!(seconds(after), 10.5);
        assert_eq!(seconds(before), -10.5);
    }
}
