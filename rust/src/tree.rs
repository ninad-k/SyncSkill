//! Hashing a skill folder and copying one over another.
//!
//! Three rules, the same ones `sync.py` follows, decide everything here:
//!
//! 1. One test, [`ignored`], says which entries are skipped. The hash and the copy both use
//!    it, for files, folders and links alike, so they can never disagree.
//! 2. A skipped entry is never touched: not hashed, copied, backed up or removed. A copy
//!    updates the folder in place, so a skill's `.git` survives a pull.
//! 3. Links are read through but never written through. What a link points to is hashed
//!    and copied as if it were in the skill. A link in the destination stays while it leads
//!    to the same content, and is replaced by a real file or folder when the content has
//!    to change. What it pointed to is not modified.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::clock;
use crate::{At, Res};

const SKIP: [&str; 4] = [".git", "__pycache__", "node_modules", ".venv"];

/// An entry the sync never reads, copies or removes, whatever kind it is.
pub fn ignored(name: &OsStr) -> bool {
    let name = name.as_encoded_bytes();
    SKIP.iter().any(|skip| skip.as_bytes() == name) || name.ends_with(b".pyc")
}

/// A symbolic link or, on Windows, a junction.
pub fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// True when something is at `path`, even a link that leads nowhere.
fn is_there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Remove a link, never what it points to, and note it in `unlinked`.
fn remove_link(path: &Path, unlinked: &mut Vec<PathBuf>) -> Res<()> {
    fs::remove_file(path)
        .or_else(|_| fs::remove_dir(path)) // a link to a folder, on Windows
        .at("remove the link", path)?;
    unlinked.push(path.to_path_buf());
    Ok(())
}

/// The path with every link in it followed.
fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| follow_links(path))
}

/// What [`real`] gives when the system cannot say: the path worked out one name at a
/// time. Some drives (RAM disks, some network and cloud drives) cannot name the place a
/// path leads to, and then two paths to one folder must still come out the same, or a
/// copy would not see that its source and its destination are one.
fn follow_links(path: &Path) -> PathBuf {
    let start = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let parts = |p: &Path| -> Vec<OsString> {
        p.components()
            .rev()
            .map(|c| c.as_os_str().to_os_string())
            .collect()
    };
    let mut todo = parts(&start); // the names still to walk, the next one last
    let mut done = PathBuf::new();
    let mut links = 0;
    while let Some(part) = todo.pop() {
        match Path::new(&part).components().next() {
            None | Some(Component::CurDir) => continue,
            Some(Component::ParentDir) => {
                done.pop();
                continue;
            }
            // a drive, the root or a name: `push` starts again from a drive or a root
            Some(_) => done.push(&part),
        }
        if links < 64
            && let Ok(target) = fs::read_link(&done)
        {
            links += 1;
            done.pop(); // a link is read from the folder it is in
            todo.extend(parts(&target));
        }
    }
    done
}

fn with(above: &[PathBuf], folder: PathBuf) -> Vec<PathBuf> {
    let mut all = above.to_vec();
    all.push(folder);
    all
}

/// The subfolders and files to sync in `folder`, each sorted by name.
struct Entries {
    dirs: Vec<OsString>,
    files: Vec<OsString>,
}

/// Links are followed, so a link to a folder counts as a folder. Left out are ignored
/// names, broken links, anything that is neither a file nor a folder, and a link back to
/// one of the folders in `above` (the real paths of the folders we are already inside).
fn entries(folder: &Path, above: &[PathBuf]) -> Res<Entries> {
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).at("list", folder)? {
        names.push(entry.at("list", folder)?.file_name());
    }
    // By code point, as Python sorts them. The hash depends on this order.
    names.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));

    let mut found = Entries {
        dirs: Vec::new(),
        files: Vec::new(),
    };
    for name in names {
        if ignored(&name) {
            continue;
        }
        let path = folder.join(&name);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if !above.contains(&real(&path)) {
                found.dirs.push(name);
            }
        } else if meta.is_file() {
            found.files.push(name);
        }
    }
    Ok(found)
}

/// Every file to sync under `root`, as (path under root with `/`, full path).
///
/// A folder's own files come first, then its subfolders, each sorted by name.
fn walk(root: &Path, above: &[PathBuf]) -> Res<Vec<(Vec<u8>, PathBuf)>> {
    let mut out = Vec::new();
    if root.is_dir() {
        walk_into(root, above, &[], &mut out)?;
    }
    Ok(out)
}

fn walk_into(
    dir: &Path,
    above: &[PathBuf],
    rel: &[u8],
    out: &mut Vec<(Vec<u8>, PathBuf)>,
) -> Res<()> {
    let above = with(above, real(dir));
    let found = entries(dir, &above)?;
    for name in &found.files {
        out.push(([rel, name.as_encoded_bytes()].concat(), dir.join(name)));
    }
    for name in &found.dirs {
        let rel = [rel, name.as_encoded_bytes(), b"/"].concat();
        walk_into(&dir.join(name), &above, &rel, out)?;
    }
    Ok(())
}

/// Content hash of a skill folder, and its newest file's modified time.
///
/// The hash covers each file's path under the folder and the SHA-256 of its bytes, in
/// the order [`walk`] gives. It is the same value `sync.py` computes.
pub fn digest(root: &Path) -> Res<(String, f64)> {
    let mut hash = Sha256::new();
    let mut newest = 0.0f64;
    for (rel, path) in walk(root, &[])? {
        hash.update(&rel);
        hash.update(file_hash(&path)?);
        let modified = fs::metadata(&path)
            .and_then(|m| m.modified())
            .at("read", &path)?;
        newest = newest.max(clock::seconds(modified));
    }
    Ok((hex(&hash.finalize()), newest))
}

fn file_hash(path: &Path) -> Res<Vec<u8>> {
    let mut file = File::open(path).at("read", path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).at("read", path)?;
        if n == 0 {
            return Ok(hash.finalize().to_vec());
        }
        hash.update(&buf[..n]);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn same_file(a: &Path, b: &Path) -> Res<bool> {
    let len = |p: &Path| fs::metadata(p).map(|m| m.len()).at("read", p);
    if len(a)? != len(b)? {
        return Ok(false);
    }
    Ok(fs::read(a).at("read", a)? == fs::read(b).at("read", b)?)
}

/// True when two folders hold the same synced files.
fn same(a: &Path, b: &Path, a_above: &[PathBuf], b_above: &[PathBuf]) -> Res<bool> {
    let files_a: BTreeMap<Vec<u8>, PathBuf> = walk(a, a_above)?.into_iter().collect();
    let files_b: BTreeMap<Vec<u8>, PathBuf> = walk(b, b_above)?.into_iter().collect();
    if !files_a.keys().eq(files_b.keys()) {
        return Ok(false);
    }
    for (rel, path) in &files_a {
        if !same_file(path, &files_b[rel])? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Remove one synced entry: a link itself, a file, or a folder's synced files.
fn drop_entry(path: &Path, above: &[PathBuf], unlinked: &mut Vec<PathBuf>) -> Res<()> {
    if is_link(path) {
        return remove_link(path, unlinked);
    }
    if !path.is_dir() {
        return fs::remove_file(path).at("remove", path);
    }
    let above = with(above, real(path));
    let found = entries(path, &above)?;
    for name in found.files.iter().chain(&found.dirs) {
        drop_entry(&path.join(name), &above, unlinked)?;
    }
    let _ = fs::remove_dir(path); // it stays if it still holds entries that are not synced
    Ok(())
}

/// Make the synced files in `dst` the same as those in `src`.
///
/// Ignored entries in `dst` stay where they are. A link in `dst` is never written
/// through: one that already leads to the same content is left alone, any other is taken
/// out (and noted in `unlinked`) so that a real file or folder can take its place. Where
/// a link makes `src` and `dst` one folder or one file, there is nothing to copy, and
/// removing the old copy first would destroy the only one.
fn mirror(
    src: &Path,
    dst: &Path,
    unlinked: &mut Vec<PathBuf>,
    s_above: &[PathBuf],
    d_above: &[PathBuf],
) -> Res<()> {
    fs::create_dir_all(dst).at("create the folder", dst)?;
    let (real_src, real_dst) = (real(src), real(dst));
    if real_src == real_dst {
        return Ok(());
    }
    let (s_above, d_above) = (with(s_above, real_src), with(d_above, real_dst));
    let from = entries(src, &s_above)?;
    let to = entries(dst, &d_above)?;

    for name in to.files.iter().filter(|n| !from.files.contains(n)) {
        drop_entry(&dst.join(name), &d_above, unlinked)?;
    }
    for name in to.dirs.iter().filter(|n| !from.dirs.contains(n)) {
        drop_entry(&dst.join(name), &d_above, unlinked)?;
    }

    for name in &from.files {
        let (s, d) = (src.join(name), dst.join(name));
        if is_link(&d) {
            if d.is_file() && same_file(&s, &d)? {
                continue;
            }
            remove_link(&d, unlinked)?;
        } else if d.is_dir() {
            return Err(format!(
                "cannot put a file at {}: the folder there holds files that are not synced",
                d.display()
            ));
        } else if is_there(&d) {
            if real(&s) == real(&d) {
                continue;
            }
            fs::remove_file(&d).at("replace", &d)?;
        }
        copy_file(&s, &d)?;
    }
    for name in &from.dirs {
        let (s, d) = (src.join(name), dst.join(name));
        if is_link(&d) {
            if d.is_dir() && same(&s, &d, &s_above, &d_above)? {
                continue;
            }
            remove_link(&d, unlinked)?;
        }
        mirror(&s, &d, unlinked, &s_above, &d_above)?;
    }
    copy_folder_times(src, dst);
    Ok(())
}

/// Copy a file with its modified time and permissions, as Python's `shutil.copy2` does.
#[cfg(unix)]
fn copy_file(src: &Path, dst: &Path) -> Res<()> {
    use std::fs::FileTimes;

    let mut from = File::open(src).at("read", src)?;
    let meta = from.metadata().at("read", src)?;
    let mut to = File::create(dst).at("write", dst)?;
    std::io::copy(&mut from, &mut to).at("write", dst)?;
    let mut times = FileTimes::new();
    if let Ok(t) = meta.modified() {
        times = times.set_modified(t);
    }
    if let Ok(t) = meta.accessed() {
        times = times.set_accessed(t);
    }
    // Times first and permissions last: the file may be read-only from here on.
    to.set_times(times).at("set the time of", dst)?;
    to.set_permissions(meta.permissions())
        .at("set the permissions of", dst)
}

/// On Windows the system's own copy keeps the modified time and the attributes.
#[cfg(not(unix))]
fn copy_file(src: &Path, dst: &Path) -> Res<()> {
    fs::copy(src, dst).map(|_| ()).at("write", dst)
}

/// Give a copied folder the times and permissions of its source. Nothing depends on
/// them, so a failure is ignored, as it is in the Python tool.
fn copy_folder_times(src: &Path, dst: &Path) {
    use std::fs::FileTimes;

    let Ok(meta) = fs::metadata(src) else { return };
    let Ok(folder) = open_folder(dst) else { return };
    let mut times = FileTimes::new();
    if let Ok(t) = meta.modified() {
        times = times.set_modified(t);
    }
    if let Ok(t) = meta.accessed() {
        times = times.set_accessed(t);
    }
    let _ = folder.set_times(times);
    if cfg!(unix) {
        let _ = folder.set_permissions(meta.permissions());
    }
}

#[cfg(unix)]
fn open_folder(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

#[cfg(windows)]
fn open_folder(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // needed to open a folder at all
    fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

#[cfg(not(any(unix, windows)))]
fn open_folder(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

/// Make the skill at `dst` the same as the one at `src`, backing up `dst` first.
///
/// Only synced files are compared, backed up, copied or removed. `dst` may be a link to
/// a folder: then that folder is the skill. Returns the links inside `dst` that had to
/// be taken out.
pub fn copy_skill(src: &Path, dst: &Path, backup_root: &Path) -> Res<Vec<PathBuf>> {
    let mut unlinked = Vec::new();
    if dst.is_dir() {
        let name = dst.file_name().unwrap_or_default();
        let mut target = backup_root.join(name);
        let mut i = 1;
        while target.exists() {
            // the same skill overwritten twice in one second
            let mut numbered = name.to_os_string();
            numbered.push(format!(".{i}"));
            target = backup_root.join(numbered);
            i += 1;
        }
        mirror(dst, &target, &mut Vec::new(), &[], &[])?;
    } else if is_link(dst) {
        remove_link(dst, &mut unlinked)?; // a broken link where the skill goes
    } else if is_there(dst) {
        return Err(format!(
            "{} is in the way: it is not a folder",
            dst.display()
        ));
    }
    mirror(src, dst, &mut unlinked, &[], &[])?;
    Ok(unlinked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_names() {
        for name in [
            ".git",
            "__pycache__",
            "node_modules",
            ".venv",
            "x.pyc",
            ".pyc",
        ] {
            assert!(ignored(OsStr::new(name)), "{name}");
        }
        for name in [
            ".gitignore",
            "git",
            ".GIT",
            "Node_Modules",
            "x.py",
            "x.pyc.txt",
            "venv",
            "",
        ] {
            assert!(!ignored(OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn hex_is_lower_case_and_padded() {
        assert_eq!(hex(&[0, 1, 0xab, 0xff]), "0001abff");
    }

    #[test]
    fn empty_folder_hashes_to_the_empty_hash() {
        let dir = std::env::temp_dir().join(format!("syncskill-tree-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (hash, newest) = digest(&dir).unwrap();
        fs::remove_dir(&dir).unwrap();
        assert_eq!(
            hash,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(newest, 0.0);
    }

    #[cfg(unix)]
    #[test]
    fn links_followed_by_hand_match_the_system() {
        use std::os::unix::fs::symlink;

        let base = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("syncskill-links-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("real/inner")).unwrap();
        fs::write(base.join("real/inner/file"), "x").unwrap();
        symlink(base.join("real"), base.join("abs")).unwrap(); // an absolute link
        symlink("real/inner", base.join("rel")).unwrap(); // a relative one
        symlink("../abs", base.join("real/up")).unwrap(); // a link through a link
        symlink("loop", base.join("loop")).unwrap(); // a link to itself
        for path in [
            "real",
            "abs",
            "rel",
            "abs/inner/file",
            "rel/file",
            "real/up/inner",
            "abs/up/up/inner/../inner/file",
            "./rel/.",
        ] {
            let path = base.join(path);
            assert_eq!(
                follow_links(&path),
                fs::canonicalize(&path).unwrap(),
                "{}",
                path.display()
            );
        }
        // Where the system gives up, the walk still ends.
        assert!(fs::canonicalize(base.join("loop")).is_err());
        assert_eq!(follow_links(&base.join("loop")), base.join("loop"));
        assert_eq!(
            follow_links(&base.join("missing/x")),
            base.join("missing/x")
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn missing_folder_hashes_like_an_empty_one() {
        let (hash, _) = digest(Path::new("no/such/folder/anywhere")).unwrap();
        assert_eq!(
            hash,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
