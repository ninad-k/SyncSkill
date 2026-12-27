//! The few `os.path` functions whose exact result ends up in a file or in the output.

use std::path::{Path, PathBuf};

use crate::{At, Res};

/// A path as text, for JSON and messages.
pub fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `os.path.abspath`: made absolute against the working folder, with `.`, `..`, doubled
/// and trailing separators removed, and without looking at the disk.
///
/// The result is the key of this folder's entry in the state file, so it has to be the
/// same text the Python tool arrives at.
pub fn abspath(path: &Path) -> Res<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .at("read", Path::new("the working folder"))?
            .join(path)
    };
    Ok(normalise(&joined))
}

#[cfg(unix)]
fn normalise(path: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let bytes = path.as_os_str().as_bytes();
    // POSIX gives a path that starts with exactly two slashes a meaning of its own.
    let lead = if bytes.starts_with(b"//") && !bytes.starts_with(b"///") {
        2
    } else {
        1
    };
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in bytes.split(|b| *b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop(); // the parent of the root is the root
            }
            _ => parts.push(part),
        }
    }
    let mut out = vec![b'/'; lead];
    out.extend(parts.join(&b'/'));
    PathBuf::from(OsString::from_vec(out))
}

#[cfg(not(unix))]
fn normalise(path: &Path) -> PathBuf {
    // On Windows the system does the work, as it does for Python.
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = full.to_string_lossy();
    let trimmed = text.trim_end_matches(['\\', '/']);
    // `C:` alone means the current folder of that drive, so a root keeps its separator.
    if trimmed.is_empty() || trimmed.ends_with(':') || full.parent().is_none() {
        full
    } else {
        PathBuf::from(trimmed)
    }
}

/// `os.path.normcase`: lower case with backslashes on Windows, unchanged elsewhere.
pub fn normcase(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_string()
    }
}

/// `os.path.dirname` of an absolute, normalised path. The root is its own parent.
pub fn dirname(path: &Path) -> PathBuf {
    path.parent().unwrap_or(path).to_path_buf()
}

/// The part of `path` below `base`, with `/` between the names on every system.
pub fn below(path: &Path, base: &Path) -> String {
    let rest = path.strip_prefix(base).unwrap_or(path);
    let names: Vec<String> = rest
        .iter()
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    names.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn abspath_normalises_like_python() {
        let abs = |s: &str| text(&abspath(Path::new(s)).unwrap());
        assert_eq!(abs("/a/b/../c"), "/a/c");
        assert_eq!(abs("/a/./b//c/"), "/a/b/c");
        assert_eq!(abs("/../.."), "/");
        assert_eq!(abs("/"), "/");
        assert_eq!(abs("//a//b"), "//a/b");
        assert_eq!(abs("///a"), "/a");
        let cwd = text(&std::env::current_dir().unwrap());
        assert_eq!(abs("x/../y"), format!("{}/y", cwd.trim_end_matches('/')));
        assert_eq!(abs("."), cwd);
    }

    #[cfg(windows)]
    #[test]
    fn abspath_normalises_like_python() {
        let abs = |s: &str| text(&abspath(Path::new(s)).unwrap());
        assert_eq!(abs("C:/a/b/../c/"), "C:\\a\\c");
        assert_eq!(abs("C:\\a\\.\\b\\"), "C:\\a\\b");
        assert_eq!(abs("C:\\"), "C:\\");
    }

    #[test]
    fn normcase_only_changes_windows_paths() {
        if cfg!(windows) {
            assert_eq!(normcase("C:/Users/Me"), "c:\\users\\me");
        } else {
            assert_eq!(normcase("/Users/Me"), "/Users/Me");
        }
    }

    #[test]
    fn below_uses_forward_slashes() {
        let base = Path::new("skills");
        assert_eq!(below(&base.join("alpha").join("lib"), base), "alpha/lib");
        assert_eq!(below(&base.join("alpha"), base), "alpha");
    }

    #[test]
    fn dirname_of_the_root_is_the_root() {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        assert_eq!(dirname(Path::new(root)), Path::new(root));
        assert_eq!(
            dirname(&Path::new(root).join("a").join("b")),
            Path::new(root).join("a")
        );
    }
}
