//! Runs the real program against a home folder and a shared folder made for each test.
//!
//! `tests/test_parity.py` in the repository compares every command with `sync.py`. These
//! tests need no Python, so `cargo test` alone shows the program working on each system,
//! including the parts that differ between them: links, junctions, line ends and the
//! scheduler.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

const SKILLS: &str = "home/.claude/skills";
const SHARED: &str = "share/ClaudeSync";
const REMOTE: &str = "share/ClaudeSync/skills";

/// One machine's home folder and one shared folder, removed again at the end.
struct World {
    root: PathBuf,
}

struct Ran {
    code: i32,
    /// What was printed, parsed. `Null` when nothing was.
    out: Value,
    stdout: String,
    stderr: String,
}

impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("syncskill-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for dir in ["home/.claude/skills", "share", "else", "bin"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        World { root: real(&root) }
    }

    fn path(&self, rel: &str) -> PathBuf {
        rel.split('/')
            .fold(self.root.clone(), |p, part| p.join(part))
    }

    fn text(&self, rel: &str) -> String {
        self.path(rel).to_string_lossy().into_owned()
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    }

    fn read(&self, rel: &str) -> String {
        let path = self.path(rel);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn json(&self, rel: &str) -> Value {
        serde_json::from_str(&self.read(rel)).unwrap()
    }

    fn exists(&self, rel: &str) -> bool {
        fs::symlink_metadata(self.path(rel)).is_ok()
    }

    fn skill(&self, root: &str, name: &str, files: &[(&str, &str)]) {
        for (rel, content) in files {
            self.write(&format!("{root}/{name}/{rel}"), content);
        }
    }

    /// Run the program with this world's home and nothing else on the PATH.
    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> Ran {
        let mut command = Command::new(env!("CARGO_BIN_EXE_syncskill"));
        command
            .args(args)
            .current_dir(&self.root)
            .env("CLAUDE_SYNC_HOME", self.path("home"))
            .env("PATH", self.path("bin"))
            .env_remove("CLAUDE_SYNC_DIR")
            .env_remove("OneDrive");
        for (name, value) in env {
            command.env(name, value);
        }
        let done = command.output().expect("the program starts");
        let stdout = String::from_utf8(done.stdout).expect("the output is UTF-8");
        Ran {
            code: done.status.code().expect("the program exits"),
            out: serde_json::from_str(&stdout).unwrap_or(Value::Null),
            stdout,
            stderr: String::from_utf8_lossy(&done.stderr).into_owned(),
        }
    }

    fn run(&self, args: &[&str]) -> Ran {
        let dir = self.text(SHARED);
        let mut all = args.to_vec();
        all.extend(["--dir", &dir]);
        self.run_with(&all, &[])
    }

    /// Run a command that has to work, and return what it printed.
    fn ok(&self, args: &[&str]) -> Value {
        let ran = self.run(args);
        assert_eq!(ran.code, 0, "{args:?} failed: {}{}", ran.stdout, ran.stderr);
        ran.out
    }

    fn sync_all(&self) -> Value {
        self.ok(&["apply", "--push", "all", "--pull", "all"])
    }

    /// The folder where this machine records its unattended runs.
    fn machine_dir(&self) -> String {
        let machines = self.path(&format!("{SHARED}/machines"));
        let mut names: Vec<_> = fs::read_dir(machines)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "one machine ran here");
        format!("{SHARED}/machines/{}", names.remove(0).to_string_lossy())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The path as the system knows it, so that paths the program prints can be compared with
/// ours: no links in it and, on Windows, no short names and no `\\?\` in front.
fn real(path: &Path) -> PathBuf {
    let full = fs::canonicalize(path).unwrap();
    match full.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(plain) if plain.as_bytes().get(1) == Some(&b':') => PathBuf::from(plain),
        _ => full,
    }
}

/// This program's own path, as it reports it.
fn exe() -> String {
    real(Path::new(env!("CARGO_BIN_EXE_syncskill")))
        .to_string_lossy()
        .into_owned()
}

fn modified(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

fn set_modified(path: &Path, when: SystemTime) {
    let file = if path.is_dir() {
        open_folder(path)
    } else {
        File::options().write(true).open(path)
    };
    file.and_then(|f| f.set_modified(when))
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

#[cfg(windows)]
fn open_folder(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    // write attributes, with the flag Windows needs to open a folder at all
    File::options()
        .access_mode(0x0100)
        .custom_flags(0x0200_0000)
        .open(path)
}

#[cfg(not(windows))]
fn open_folder(path: &Path) -> std::io::Result<File> {
    File::open(path)
}

fn long_ago(seconds: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(seconds)
}

/// A link at `link` to `target`. False where this user may not make one (Windows without
/// developer mode), so the test can stop there.
fn symlink(target: &Path, link: &Path) -> bool {
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    if let Err(e) = &made {
        eprintln!("skipped: cannot make a link here ({e})");
    }
    made.is_ok()
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).unwrap().file_type().is_symlink()
}

fn names(v: &Value) -> Vec<&str> {
    v.as_array()
        .expect("a list")
        .iter()
        .map(|n| n.as_str().expect("a name"))
        .collect()
}

// ---------- plan and apply ----------

#[test]
fn an_empty_setup_prints_the_whole_plan() {
    let w = World::new("empty");
    let ran = w.run(&["plan"]);
    let dir = serde_json::to_string(&w.text(SHARED)).unwrap();
    let expected = format!(
        r#"{{
  "sync_dir": {dir},
  "manifest_exists": false,
  "manifest_updated": null,
  "skills": {{
    "push": [],
    "pull": [],
    "conflicts": [],
    "settling": [],
    "identical": 0
  }},
  "mcp": {{
    "missing_here": [],
    "not_in_manifest": [],
    "differs_from_manifest": []
  }},
  "uv": {{
    "uv_installed": false,
    "missing_here": [],
    "not_in_manifest": []
  }},
  "account": {{
    "plugins": [],
    "connectors": []
  }}
}}
"#
    );
    // Lines end as they do in a text file on this system, which is what Python prints.
    let expected = if cfg!(windows) {
        expected.replace('\n', "\r\n")
    } else {
        expected
    };
    assert_eq!((ran.code, ran.stdout.as_str()), (0, expected.as_str()));
    assert!(!w.exists(SHARED), "a plan changes nothing");
}

#[test]
fn the_program_carries_the_version_of_the_plugin() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.claude-plugin/plugin.json");
    let plugin: Value = serde_json::from_str(&fs::read_to_string(manifest).unwrap()).unwrap();
    let version = plugin["version"]
        .as_str()
        .expect("the plugin has a version");
    assert_eq!(
        version,
        env!("CARGO_PKG_VERSION"),
        "rust/Cargo.toml and plugin.json differ"
    );

    let w = World::new("version");
    let ran = w.run_with(&["--version"], &[]);
    assert_eq!(
        (ran.code, ran.stdout.trim_end()),
        (0, format!("syncskill {version}").as_str())
    );
}

#[test]
fn skills_travel_both_ways_and_only_a_double_edit_is_a_conflict() {
    let w = World::new("threeway");
    for name in ["mine", "theirs", "both", "same"] {
        w.skill(
            SKILLS,
            name,
            &[("SKILL.md", "v1\n"), ("ref/notes.md", "n\n")],
        );
    }
    w.skill(REMOTE, "new", &[("SKILL.md", "from another machine\n")]);

    let plan = w.ok(&["plan"]);
    assert_eq!(
        names(&plan["skills"]["push"]),
        ["both", "mine", "same", "theirs"]
    );
    assert_eq!(names(&plan["skills"]["pull"]), ["new"]);
    let done = w.sync_all();
    assert_eq!(names(&done["pushed"]), ["both", "mine", "same", "theirs"]);
    assert_eq!(names(&done["pulled"]), ["new"]);
    assert!(done.get("backup").is_none(), "nothing was overwritten");
    assert_eq!(
        w.read(&format!("{SKILLS}/new/SKILL.md")),
        "from another machine\n"
    );
    assert_eq!(w.ok(&["plan"])["skills"]["identical"], json!(5));

    w.write(&format!("{SKILLS}/mine/SKILL.md"), "v2 local\n");
    w.write(&format!("{REMOTE}/theirs/SKILL.md"), "v2 remote\n");
    w.write(&format!("{SKILLS}/both/SKILL.md"), "v2 local\n");
    w.write(&format!("{REMOTE}/both/SKILL.md"), "v2 remote\n");
    let plan = w.ok(&["plan"]);
    assert_eq!(names(&plan["skills"]["push"]), ["mine"]);
    assert_eq!(names(&plan["skills"]["pull"]), ["theirs"]);
    assert_eq!(plan["skills"]["conflicts"][0]["name"], json!("both"));

    let done = w.sync_all();
    assert_eq!(
        (names(&done["pushed"]), names(&done["pulled"])),
        (vec!["mine"], vec!["theirs"])
    );
    assert_eq!(w.read(&format!("{REMOTE}/mine/SKILL.md")), "v2 local\n");
    assert_eq!(w.read(&format!("{SKILLS}/theirs/SKILL.md")), "v2 remote\n");
    assert_eq!(
        w.read(&format!("{SKILLS}/both/SKILL.md")),
        "v2 local\n",
        "a conflict is left alone"
    );

    // What was overwritten is in the backup, on the side it was taken from.
    let backup = PathBuf::from(done["backup"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(backup.join("remote/mine/SKILL.md")).unwrap(),
        "v1\n"
    );
    assert_eq!(
        fs::read_to_string(backup.join("local/theirs/SKILL.md")).unwrap(),
        "v1\n"
    );
    assert_eq!(
        fs::read_to_string(backup.join("local/theirs/ref/notes.md")).unwrap(),
        "n\n"
    );

    // The person settles the conflict by naming the side to keep.
    let done = w.ok(&["apply", "--pull", "both"]);
    assert_eq!(names(&done["pulled"]), ["both"]);
    assert_eq!(w.read(&format!("{SKILLS}/both/SKILL.md")), "v2 remote\n");
    assert_eq!(w.ok(&["plan"])["skills"]["identical"], json!(5));
}

#[test]
fn a_read_only_file_is_replaced_like_any_other() {
    let w = World::new("readonly");
    w.skill(
        SKILLS,
        "alpha",
        &[("SKILL.md", "a\n"), ("notes.md", "old\n")],
    );
    w.sync_all();

    // Another machine changes the file. Here it may not be written.
    w.write(&format!("{REMOTE}/alpha/notes.md"), "new\n");
    let mine = w.path(&format!("{SKILLS}/alpha/notes.md"));
    let mut locked = fs::metadata(&mine).unwrap().permissions();
    locked.set_readonly(true);
    fs::set_permissions(&mine, locked).unwrap();

    let done = w.sync_all();
    assert_eq!(names(&done["pulled"]), ["alpha"]);
    assert_eq!(w.read(&format!("{SKILLS}/alpha/notes.md")), "new\n");
    let backup = PathBuf::from(done["backup"].as_str().unwrap());
    let kept = backup.join("local").join("alpha").join("notes.md");
    assert_eq!(fs::read_to_string(kept).unwrap(), "old\n");
}

#[test]
fn a_pull_leaves_git_and_other_skipped_entries_alone() {
    let w = World::new("skipped");
    let kept = [
        (".git/HEAD", "ref: refs/heads/main\n"),
        (".git/objects/ab/cdef", "blob"),
        ("node_modules/pkg/index.js", "module\n"),
        (".venv/pyvenv.cfg", "home = /usr\n"),
        ("scripts/__pycache__/run.cpython-312.pyc", "bytecode"),
        ("scripts/old.pyc", "bytecode"),
    ];
    w.skill(
        SKILLS,
        "alpha",
        &[("SKILL.md", "v1\n"), ("scripts/run.py", "print(1)\n")],
    );
    w.skill(SKILLS, "alpha", &kept);
    w.sync_all();
    for (rel, _) in kept {
        assert!(
            !w.exists(&format!("{REMOTE}/alpha/{rel}")),
            "{rel} was shared"
        );
    }
    assert_eq!(
        w.ok(&["plan"])["skills"]["identical"],
        json!(1),
        "skipped entries are not hashed"
    );

    w.write(&format!("{REMOTE}/alpha/SKILL.md"), "v2 remote\n");
    fs::remove_dir_all(w.path(&format!("{REMOTE}/alpha/scripts"))).unwrap();
    assert_eq!(names(&w.sync_all()["pulled"]), ["alpha"]);
    assert_eq!(w.read(&format!("{SKILLS}/alpha/SKILL.md")), "v2 remote\n");
    assert!(
        !w.exists(&format!("{SKILLS}/alpha/scripts/run.py")),
        "a removed file is removed"
    );
    for (rel, content) in kept {
        assert_eq!(w.read(&format!("{SKILLS}/alpha/{rel}")), content, "{rel}");
    }
}

#[test]
fn copies_keep_the_times_of_files_and_folders() {
    let w = World::new("times");
    w.skill(
        SKILLS,
        "alpha",
        &[("SKILL.md", "v1\n"), ("lib/a.py", "a\n")],
    );
    let local = w.path(&format!("{SKILLS}/alpha"));
    set_modified(&local.join("SKILL.md"), long_ago(5000));
    set_modified(&local.join("lib/a.py"), long_ago(4000));
    set_modified(&local.join("lib"), long_ago(3000));
    set_modified(&local, long_ago(2000));
    w.sync_all();
    let remote = w.path(&format!("{REMOTE}/alpha"));
    for rel in ["SKILL.md", "lib/a.py", "lib", ""] {
        assert_eq!(
            modified(&remote.join(rel)),
            modified(&local.join(rel)),
            "{rel:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn copies_keep_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let w = World::new("modes");
    w.skill(
        SKILLS,
        "alpha",
        &[
            ("SKILL.md", "v1\n"),
            ("run.sh", "#!/bin/sh\n"),
            ("locked.md", "l\n"),
        ],
    );
    let mode = |rel: &str| fs::metadata(w.path(rel)).unwrap().permissions().mode() & 0o777;
    let chmod = |rel: &str, mode| {
        fs::set_permissions(w.path(rel), fs::Permissions::from_mode(mode)).unwrap()
    };
    chmod(&format!("{SKILLS}/alpha/run.sh"), 0o755);
    chmod(&format!("{SKILLS}/alpha/locked.md"), 0o444);
    w.sync_all();
    assert_eq!(mode(&format!("{REMOTE}/alpha/run.sh")), 0o755);
    assert_eq!(mode(&format!("{REMOTE}/alpha/locked.md")), 0o444);

    // A read-only file is still replaced by a newer one.
    chmod(&format!("{SKILLS}/alpha/locked.md"), 0o644);
    w.write(&format!("{SKILLS}/alpha/locked.md"), "l2\n");
    chmod(&format!("{SKILLS}/alpha/locked.md"), 0o444);
    assert_eq!(names(&w.sync_all()["pushed"]), ["alpha"]);
    assert_eq!(w.read(&format!("{REMOTE}/alpha/locked.md")), "l2\n");
}

#[test]
fn apply_refuses_names_that_are_paths_or_unknown() {
    let w = World::new("names");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "a\n")]);
    w.skill(REMOTE, "beta", &[("SKILL.md", "b\n")]);
    for (args, message) in [
        (
            &["apply", "--push", "../x,a/b"][..],
            "not a skill name: ../x, a/b",
        ),
        (&["apply", "--pull", ".."], "not a skill name: .."),
        (&["apply", "--push", "nope"], "no local skill named nope"),
        (&["apply", "--pull", "nope"], "no synced skill named nope"),
        (
            &["apply", "--push", "alpha", "--pull", "alpha,beta"],
            "both pushed and pulled: alpha",
        ),
    ] {
        let ran = w.run(args);
        assert_eq!(
            (ran.code, ran.stderr.trim(), ran.stdout.as_str()),
            (1, message, ""),
            "{args:?}"
        );
    }
    assert!(
        !w.exists(&format!("{REMOTE}/alpha")),
        "a refused request copies nothing"
    );
    assert_eq!(w.ok(&["apply"]), json!({"pushed": [], "pulled": []}));
    assert_eq!(
        names(&w.ok(&["apply", "--push", " alpha , "])["pushed"]),
        ["alpha"]
    );
}

#[test]
fn something_that_is_not_a_folder_is_never_overwritten() {
    let w = World::new("inway");
    w.skill(REMOTE, "alpha", &[("SKILL.md", "a\n")]);
    w.write(
        &format!("{SKILLS}/alpha"),
        "a file where the skill would go\n",
    );
    let ran = w.run(&["apply", "--pull", "alpha"]);
    assert_eq!(ran.code, 1);
    assert!(
        ran.stderr.contains("is in the way: it is not a folder"),
        "{}",
        ran.stderr
    );
    assert_eq!(
        w.read(&format!("{SKILLS}/alpha")),
        "a file where the skill would go\n"
    );
}

#[test]
fn the_same_skill_backed_up_twice_gets_a_numbered_folder() {
    let w = World::new("twice");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "new\n")]);
    w.skill(REMOTE, "alpha", &[("SKILL.md", "old 1\n")]);
    let (src, dst) = (
        w.path(&format!("{SKILLS}/alpha")),
        w.path(&format!("{REMOTE}/alpha")),
    );
    let backups = w.path("backups");
    syncskill::tree::copy_skill(&src, &dst, &backups).unwrap();
    w.write(&format!("{REMOTE}/alpha/SKILL.md"), "old 2\n");
    syncskill::tree::copy_skill(&src, &dst, &backups).unwrap();
    assert_eq!(w.read("backups/alpha/SKILL.md"), "old 1\n");
    assert_eq!(w.read("backups/alpha.1/SKILL.md"), "old 2\n");
    assert_eq!(w.read(&format!("{REMOTE}/alpha/SKILL.md")), "new\n");
}

// ---------- links ----------

#[test]
fn links_are_read_through_and_never_written_through() {
    let w = World::new("links");
    w.write("else/common/a.py", "a v1\n");
    w.write("else/common/sub/b.py", "b v1\n");
    w.write("else/common/.git/HEAD", "ref\n");
    w.write("else/notes.md", "notes v1\n");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "v1\n")]);
    let skill = w.path(&format!("{SKILLS}/alpha"));
    if !symlink(&w.path("else/common"), &skill.join("lib")) {
        return;
    }
    assert!(symlink(&w.path("else/notes.md"), &skill.join("notes.md")));
    assert!(symlink(&w.path("else/missing"), &skill.join("gone")));
    assert!(symlink(&skill, &skill.join("loop")));

    // A push copies what the links lead to, as ordinary files.
    assert_eq!(names(&w.sync_all()["pushed"]), ["alpha"]);
    assert_eq!(w.read(&format!("{REMOTE}/alpha/lib/sub/b.py")), "b v1\n");
    assert_eq!(w.read(&format!("{REMOTE}/alpha/notes.md")), "notes v1\n");
    assert!(!is_link(&w.path(&format!("{REMOTE}/alpha/lib"))));
    for left_out in ["lib/.git", "gone", "loop"] {
        assert!(
            !w.exists(&format!("{REMOTE}/alpha/{left_out}")),
            "{left_out}"
        );
    }
    assert_eq!(w.ok(&["plan"])["skills"]["identical"], json!(1));

    // A pull that changes nothing behind a link leaves the link in place.
    w.write(&format!("{REMOTE}/alpha/SKILL.md"), "v2 remote\n");
    let done = w.sync_all();
    assert_eq!(names(&done["pulled"]), ["alpha"]);
    assert!(done.get("unlinked").is_none(), "{done}");
    assert!(is_link(&skill.join("lib")) && is_link(&skill.join("notes.md")));

    // A pull that changes what a link leads to replaces the link and says so.
    w.write(&format!("{REMOTE}/alpha/lib/a.py"), "a v2 remote\n");
    w.write(&format!("{REMOTE}/alpha/notes.md"), "notes v2 remote\n");
    let done = w.sync_all();
    assert_eq!(names(&done["unlinked"]), ["alpha/notes.md", "alpha/lib"]);
    assert!(!is_link(&skill.join("lib")) && !is_link(&skill.join("notes.md")));
    assert_eq!(w.read(&format!("{SKILLS}/alpha/lib/a.py")), "a v2 remote\n");
    assert_eq!(
        w.read(&format!("{SKILLS}/alpha/notes.md")),
        "notes v2 remote\n"
    );
    assert_eq!(
        w.read("else/common/a.py"),
        "a v1\n",
        "the link's target is not written to"
    );
    assert_eq!(w.read("else/common/.git/HEAD"), "ref\n");
    assert_eq!(w.read("else/notes.md"), "notes v1\n");
    assert!(
        is_link(&skill.join("gone")) && is_link(&skill.join("loop")),
        "skipped links stay"
    );
}

#[test]
fn a_skill_folder_that_is_a_link_is_synced_through_it() {
    let w = World::new("linkedskill");
    w.write("else/code/alpha/SKILL.md", "v1\n");
    w.write("else/code/alpha/ref/a.md", "a\n");
    w.write("else/code/alpha/.git/HEAD", "ref\n");
    let skill = w.path(&format!("{SKILLS}/alpha"));
    if !symlink(&w.path("else/code/alpha"), &skill) {
        return;
    }
    assert_eq!(names(&w.sync_all()["pushed"]), ["alpha"]);
    w.write(&format!("{REMOTE}/alpha/SKILL.md"), "v2 remote\n");
    fs::remove_file(w.path(&format!("{REMOTE}/alpha/ref/a.md"))).unwrap();
    let done = w.sync_all();
    assert_eq!(names(&done["pulled"]), ["alpha"]);
    assert!(done.get("unlinked").is_none(), "{done}");
    assert!(is_link(&skill), "the skill folder is still a link");
    assert_eq!(w.read("else/code/alpha/SKILL.md"), "v2 remote\n");
    assert!(!w.exists("else/code/alpha/ref/a.md"));
    assert_eq!(w.read("else/code/alpha/.git/HEAD"), "ref\n");
}

#[test]
fn a_link_into_the_shared_copy_cannot_destroy_it() {
    let w = World::new("alias");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "v1\n")]);
    w.skill(
        REMOTE,
        "alpha",
        &[
            ("SKILL.md", "v1\n"),
            ("lib/a.py", "a\n"),
            ("notes.md", "notes\n"),
        ],
    );
    let skill = w.path(&format!("{SKILLS}/alpha"));
    if !symlink(&w.path(&format!("{REMOTE}/alpha/lib")), &skill.join("lib")) {
        return;
    }
    assert!(symlink(
        &w.path(&format!("{REMOTE}/alpha/notes.md")),
        &skill.join("notes.md")
    ));
    w.sync_all();
    w.write(&format!("{SKILLS}/alpha/SKILL.md"), "v2\n");
    assert_eq!(names(&w.sync_all()["pushed"]), ["alpha"]);
    assert_eq!(w.read(&format!("{REMOTE}/alpha/lib/a.py")), "a\n");
    assert_eq!(w.read(&format!("{REMOTE}/alpha/notes.md")), "notes\n");

    // The whole skill folder linked to its shared copy: both ways are one folder.
    w.skill(REMOTE, "beta", &[("SKILL.md", "b\n"), ("x/y.md", "y\n")]);
    assert!(symlink(
        &w.path(&format!("{REMOTE}/beta")),
        &w.path(&format!("{SKILLS}/beta"))
    ));
    w.ok(&["apply", "--push", "beta"]);
    w.ok(&["apply", "--pull", "beta"]);
    assert_eq!(w.read(&format!("{REMOTE}/beta/x/y.md")), "y\n");
    assert_eq!(w.read(&format!("{REMOTE}/beta/SKILL.md")), "b\n");
}

#[cfg(windows)]
#[test]
fn a_junction_counts_as_a_link() {
    let junction = |target: &Path, link: &Path| {
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "mklink: {}",
            String::from_utf8_lossy(&made.stderr)
        );
    };
    let w = World::new("junction");
    w.write("else/common/a.py", "a v1\n");
    w.write("else/common/sub/b.py", "b v1\n");
    w.write("else/common/.git/HEAD", "ref\n");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "v1\n")]);
    let skill = w.path(&format!("{SKILLS}/alpha"));
    junction(&w.path("else/common"), &skill.join("lib"));
    junction(&w.path("else/common/sub"), &skill.join("keep"));
    assert!(syncskill::tree::is_link(&skill.join("lib")));

    assert_eq!(names(&w.sync_all()["pushed"]), ["alpha"]);
    assert_eq!(w.read(&format!("{REMOTE}/alpha/lib/sub/b.py")), "b v1\n");
    assert_eq!(w.read(&format!("{REMOTE}/alpha/keep/b.py")), "b v1\n");
    assert!(!w.exists(&format!("{REMOTE}/alpha/lib/.git")));

    w.write(&format!("{REMOTE}/alpha/lib/a.py"), "a v2 remote\n");
    let done = w.sync_all();
    assert_eq!(names(&done["unlinked"]), ["alpha/lib"]);
    assert!(
        !syncskill::tree::is_link(&skill.join("lib")),
        "replaced by a real folder"
    );
    assert!(
        syncskill::tree::is_link(&skill.join("keep")),
        "an unchanged junction stays"
    );
    assert_eq!(w.read(&format!("{SKILLS}/alpha/lib/a.py")), "a v2 remote\n");
    assert_eq!(
        w.read("else/common/a.py"),
        "a v1\n",
        "the junction's target is not written to"
    );
    assert_eq!(w.read("else/common/sub/b.py"), "b v1\n");
    assert_eq!(w.read("else/common/.git/HEAD"), "ref\n");
}

#[cfg(target_os = "linux")]
#[test]
fn names_that_are_not_unicode_are_copied_inside_a_skill_and_skipped_as_a_skill() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let w = World::new("bytes");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "v1\n")]);
    let odd = OsStr::from_bytes(b"caf\xe9.md");
    fs::write(
        w.path(&format!("{SKILLS}/alpha")).join(odd),
        "latin-1 name\n",
    )
    .unwrap();
    let odd_skill = w.path(SKILLS).join(OsStr::from_bytes(b"sk\xffll"));
    fs::create_dir(&odd_skill).unwrap();
    fs::write(odd_skill.join("SKILL.md"), "x\n").unwrap();

    assert_eq!(names(&w.sync_all()["pushed"]), ["alpha"]);
    let copied = w.path(&format!("{REMOTE}/alpha")).join(odd);
    assert_eq!(fs::read_to_string(copied).unwrap(), "latin-1 name\n");
    assert_eq!(w.ok(&["plan"])["skills"]["identical"], json!(1));
}

// ---------- the manifest ----------

#[test]
fn the_manifest_holds_no_secret_and_no_home_path() {
    let w = World::new("manifest");
    let home = w.text("home");
    let config = json!({"projects": {"x": 1}, "mcpServers": {
        "gh": {"type": "stdio", "command": format!("{home}/bin/gh-mcp"), "args": ["--root", &home],
               "env": {"GH_TOKEN": "s3cr3t-token", "MODE": "prod"}},
        "web": {"type": "http", "url": "https://example.com/mcp", "headers": {"Authorization": "Bearer abc123"}},
    }});
    w.write("home/.claude.json", &config.to_string());

    let done = w.ok(&[
        "manifest",
        "--plugins",
        "legal, marketing,legal",
        "--connectors",
        "Gmail",
    ]);
    assert_eq!(
        done["manifest"],
        json!(w.text(&format!("{SHARED}/manifest.json")))
    );
    assert_eq!(
        done["added"],
        json!({"mcp": ["gh", "web"], "uv_tools": [], "account_plugins": ["legal", "marketing"],
                                    "connectors": ["Gmail"]})
    );
    let text = w.read(&format!("{SHARED}/manifest.json"));
    for secret in ["s3cr3t-token", "Bearer", "abc123", "prod"] {
        assert!(!text.contains(secret), "{secret} was shared");
    }
    assert!(
        !text.contains(&home) && !text.contains(&home.replace('\\', "\\\\")),
        "the home path was shared"
    );
    let manifest = w.json(&format!("{SHARED}/manifest.json"));
    assert_eq!(
        manifest["mcp"]["gh"],
        json!({"type": "stdio", "command": "{HOME}/bin/gh-mcp", "args": ["--root", "{HOME}"],
                                             "env": {"GH_TOKEN": "<SET_ME>", "MODE": "<SET_ME>"}})
    );
    assert_eq!(
        manifest["mcp"]["web"]["headers"],
        json!({"Authorization": "<SET_ME>"})
    );

    // Files are written as Python's text mode writes them: sorted keys, this system's line ends.
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    assert!(
        text.starts_with(&format!(
            "{{{newline}  \"account_plugins\": [{newline}    \"legal\","
        )),
        "{text:?}"
    );
    assert!(text.ends_with(&format!("{newline}}}{newline}")));
    assert_eq!(
        text.matches('\r').count(),
        if cfg!(windows) {
            text.matches('\n').count()
        } else {
            0
        }
    );
    assert!(!w.exists(&format!("{SHARED}/manifest.json.tmp")));

    // Entries are only ever added, and a second run adds nothing.
    let again = w.ok(&["manifest", "--connectors", "Notion"]);
    assert_eq!(
        again["added"],
        json!({"mcp": [], "uv_tools": [], "account_plugins": [], "connectors": ["Notion"]})
    );
    assert_eq!(
        w.json(&format!("{SHARED}/manifest.json"))["connectors"],
        json!(["Gmail", "Notion"])
    );
    let plan = w.ok(&["plan"]);
    assert_eq!(
        plan["mcp"],
        json!({"missing_here": [], "not_in_manifest": [], "differs_from_manifest": []})
    );
    assert_eq!(
        plan["account"],
        json!({"plugins": ["legal", "marketing"], "connectors": ["Gmail", "Notion"]})
    );
}

#[test]
fn another_machine_sees_which_servers_it_lacks_and_what_they_need() {
    let w = World::new("othermachine");
    let home = w.text("home");
    w.write(
        &format!("{SHARED}/manifest.json"),
        r#"{"mcp": {"gh": {"command": "{HOME}/bin/gh", "env": {"TOKEN": "<SET_ME>", "MODE": "kept"},
                          "headers": {"Authorization": "<SET_ME>"}},
                   "same": {"command": "x", "env": {"K": "<SET_ME>"}, "n": 1.0},
                   "differs": {"command": "x", "args": ["a"]}},
            "uv_tools": ["ruff"], "updated": "2026-01-02"}"#,
    );
    w.write(
        "home/.claude.json",
        r#"{"mcpServers": {"same": {"n": 1, "env": {"K": "a real secret"}, "command": "x"},
                           "differs": {"command": "x", "args": ["a", "--more"]}, "only here": {"command": "y"}}}"#,
    );
    let plan = w.ok(&["plan"]);
    assert_eq!(plan["manifest_updated"], json!("2026-01-02"));
    assert_eq!(
        plan["mcp"]["missing_here"],
        json!([{
            "name": "gh",
            "config": {"command": format!("{home}/bin/gh"), "env": {"TOKEN": "<SET_ME>", "MODE": "kept"},
                       "headers": {"Authorization": "<SET_ME>"}},
            "needs_values": ["env.TOKEN", "headers.Authorization"],
        }])
    );
    assert_eq!(plan["mcp"]["not_in_manifest"], json!(["only here"]));
    assert_eq!(plan["mcp"]["differs_from_manifest"], json!(["differs"]));
    assert_eq!(
        plan["uv"],
        json!({"uv_installed": false, "missing_here": ["ruff"], "not_in_manifest": []})
    );
}

// ---------- the unattended run ----------

#[test]
fn an_unattended_run_records_what_it_did() {
    let w = World::new("auto");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "a\n")]);
    w.skill(REMOTE, "old", &[("SKILL.md", "o\n")]);
    set_modified(&w.path(&format!("{REMOTE}/old/SKILL.md")), long_ago(3600));
    w.skill(REMOTE, "fresh", &[("SKILL.md", "still uploading\n")]);
    w.write(
        "home/.claude.json",
        r#"{"mcpServers": {"gh": {"command": "x", "env": {"T": "secret"}}}}"#,
    );

    let status = w.ok(&["auto"]);
    assert_eq!(status["ok"], json!(true));
    assert_eq!(
        (names(&status["pushed"]), names(&status["pulled"])),
        (vec!["alpha"], vec!["old"])
    );
    assert_eq!(
        names(&status["settling"]),
        ["fresh"],
        "a skill changed seconds ago waits"
    );
    assert_eq!(status["manifest_added"], json!({"mcp": ["gh"]}));
    assert_eq!(status["needs_you"], json!(false));
    let keys: Vec<&String> = status.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "run_at",
            "machine",
            "ok",
            "pushed",
            "pulled",
            "conflicts",
            "settling",
            "manifest_added",
            "uv_installed",
            "uv_failed",
            "mcp_to_add",
            "mcp_differs",
            "needs_you"
        ]
    );

    // The same status is kept on this machine and in the shared folder, with a log line.
    assert_eq!(w.json("home/.claude/claude-sync-last-run.json"), status);
    let machine = w.machine_dir();
    assert_eq!(w.json(&format!("{machine}/last-run.json")), status);
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    let run_at = status["run_at"].as_str().unwrap();
    assert_eq!(
        w.read(&format!("{machine}/sync.log")),
        format!("{run_at}  pushed 1, pulled 1, conflicts 0, uv installed 0{newline}")
    );
    assert!(
        !w.exists("home/.claude/claude-sync.lock"),
        "the lock is released"
    );
    assert_eq!(w.ok(&["status"]).as_object().unwrap().len(), 1);

    // A conflict is never settled without a person.
    w.write(&format!("{SKILLS}/alpha/SKILL.md"), "local\n");
    w.write(&format!("{REMOTE}/alpha/SKILL.md"), "remote\n");
    let status = w.ok(&["auto"]);
    assert_eq!(status["conflicts"][0]["name"], json!("alpha"));
    assert_eq!(status["needs_you"], json!(true));
    assert_eq!(w.read(&format!("{SKILLS}/alpha/SKILL.md")), "local\n");
    let log = w.read(&format!("{machine}/sync.log"));
    assert_eq!(log.lines().count(), 2);
    assert!(
        log.trim_end()
            .ends_with("conflicts 1, uv installed 0, needs /claude-sync"),
        "{log}"
    );
}

#[test]
fn only_one_sync_runs_at_a_time() {
    let w = World::new("lock");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "a\n")]);
    fs::create_dir_all(w.path(SHARED)).unwrap();
    w.write("home/.claude/claude-sync.lock", "12345");
    let ran = w.run(&["auto"]);
    assert_eq!(ran.code, 1);
    assert_eq!(ran.out["error"], json!("another sync is running"));
    assert_eq!(ran.out["ok"], json!(false));
    assert!(!w.exists(&format!("{REMOTE}/alpha")));
    assert_eq!(
        w.read("home/.claude/claude-sync.lock"),
        "12345",
        "another run's lock is not removed"
    );
    assert_eq!(
        w.json(&format!("{}/last-run.json", w.machine_dir()))["error"],
        json!("another sync is running")
    );
    assert!(
        w.read(&format!("{}/sync.log", w.machine_dir()))
            .contains("  error: another sync is running")
    );

    // A lock left behind by a run that died is taken over after half an hour.
    set_modified(&w.path("home/.claude/claude-sync.lock"), long_ago(31 * 60));
    let status = w.ok(&["auto"]);
    assert_eq!(names(&status["pushed"]), ["alpha"]);
    assert!(!w.exists("home/.claude/claude-sync.lock"));
}

#[test]
fn a_shared_folder_that_cannot_be_reached_is_reported_and_not_created() {
    let w = World::new("unreachable");
    let gone = w.text("no-such-drive/ClaudeSync");
    let ran = w.run_with(&["auto", "--dir", &gone], &[]);
    assert_eq!(ran.code, 1);
    assert_eq!(
        ran.out["error"],
        json!(format!("sync folder not reachable: {gone}"))
    );
    assert!(!w.exists("no-such-drive"));
    assert_eq!(
        w.json("home/.claude/claude-sync-last-run.json")["error"],
        ran.out["error"]
    );
}

#[test]
fn old_backups_are_pruned_and_the_log_is_trimmed() {
    let w = World::new("prune");
    w.ok(&["auto"]);
    for (name, days) in [
        ("20250101-000000", 45),
        ("20260101-000000", 5),
        (".hidden", 400),
    ] {
        w.write(
            &format!("{SHARED}/.backup/{name}/local/alpha/SKILL.md"),
            "x",
        );
        set_modified(
            &w.path(&format!("{SHARED}/.backup/{name}")),
            long_ago(days * 86400),
        );
    }
    w.write(&format!("{SHARED}/.backup/a-file"), "x");
    set_modified(
        &w.path(&format!("{SHARED}/.backup/a-file")),
        long_ago(400 * 86400),
    );
    let log = format!("{}/sync.log", w.machine_dir());
    w.write(
        &log,
        &(0..510).map(|i| format!("line {i}\n")).collect::<String>(),
    );

    w.ok(&["auto"]);
    assert!(
        !w.exists(&format!("{SHARED}/.backup/20250101-000000")),
        "older than 30 days"
    );
    for kept in ["20260101-000000", ".hidden", "a-file"] {
        assert!(w.exists(&format!("{SHARED}/.backup/{kept}")), "{kept}");
    }
    let lines: Vec<String> = w.read(&log).lines().map(str::to_string).collect();
    assert_eq!((lines.len(), lines[0].as_str()), (500, "line 11"));
    assert!(lines[499].contains("  pushed 0, pulled 0"));
}

#[cfg(unix)]
#[test]
fn missing_uv_tools_are_installed_by_the_unattended_run() {
    use std::os::unix::fs::PermissionsExt;

    let w = World::new("uv");
    w.write(
        "bin/uv",
        r#"#!/bin/sh
PATH=/usr/bin:/bin
tools="$(dirname "$0")/tools.txt"
case "$1 $2" in
"tool list")
    if [ -s "$tools" ]; then sed 's/$/ v1.0.0/' "$tools"; else echo "No tools installed"; fi ;;
"tool install")
    case "$3" in
    bad*) echo "  error: no such package: $3  " >&2; exit 1 ;;
    *) echo "$3" >> "$tools" ;;
    esac ;;
*) exit 2 ;;
esac
"#,
    );
    fs::set_permissions(w.path("bin/uv"), fs::Permissions::from_mode(0o755)).unwrap();
    w.write("bin/tools.txt", "mypy\n");
    w.write(
        &format!("{SHARED}/manifest.json"),
        r#"{"uv_tools": ["ruff", "badtool", "black"]}"#,
    );

    let plan = w.ok(&["plan"]);
    assert_eq!(
        plan["uv"],
        json!({"uv_installed": true, "missing_here": ["badtool", "black", "ruff"],
                                  "not_in_manifest": ["mypy"]})
    );
    let status = w.ok(&["auto"]);
    assert_eq!(status["uv_installed"], json!(["black", "ruff"]));
    assert_eq!(
        status["uv_failed"],
        json!(["badtool: error: no such package: badtool"])
    );
    assert_eq!(
        (status["ok"].clone(), status["needs_you"].clone()),
        (json!(false), json!(true))
    );
    assert_eq!(status["manifest_added"], json!({"uv_tools": ["mypy"]}));
    assert_eq!(w.read("bin/tools.txt"), "mypy\nblack\nruff\n");
    assert_eq!(w.ok(&["plan"])["uv"]["missing_here"], json!(["badtool"]));
}

// ---------- the command line ----------

#[test]
fn the_exit_status_tells_a_failure_from_a_wrong_command_line() {
    let w = World::new("cli");
    for args in [
        &["frobnicate"][..],
        &[],
        &["plan", "--nope"],
        &["schedule", "sometimes"],
    ] {
        let ran = w.run_with(args, &[]);
        assert_eq!(ran.code, 2, "{args:?}");
        assert!(ran.stdout.is_empty() && !ran.stderr.is_empty(), "{args:?}");
    }
    let ran = w.run_with(&["plan"], &[]);
    assert_eq!((ran.code, ran.stdout.as_str()), (1, ""));
    assert_eq!(
        ran.stderr.trim(),
        "no OneDrive folder found: pass --dir or set CLAUDE_SYNC_DIR"
    );

    let version = w.run_with(&["--version"], &[]);
    assert_eq!(
        (version.code, version.stdout.trim()),
        (0, concat!("syncskill ", env!("CARGO_PKG_VERSION")))
    );
}

#[test]
fn the_shared_folder_comes_from_the_command_line_then_the_environment() {
    let w = World::new("where");
    fs::create_dir_all(w.path("home/OneDrive")).unwrap();
    fs::create_dir_all(w.path("else/Work Drive")).unwrap();
    let found = |args: &[&str], env: &[(&str, &str)]| {
        let ran = w.run_with(args, env);
        assert_eq!(ran.code, 0, "{}", ran.stderr);
        PathBuf::from(ran.out["sync_dir"].as_str().unwrap())
    };
    assert_eq!(found(&["plan"], &[]), w.path("home/OneDrive/ClaudeSync"));
    let work = w.text("else/Work Drive");
    assert_eq!(
        found(&["plan"], &[("OneDrive", work.as_str())]),
        w.path("else/Work Drive/ClaudeSync")
    );
    let custom = w.text("else/custom");
    let env = [
        ("OneDrive", work.as_str()),
        ("CLAUDE_SYNC_DIR", custom.as_str()),
    ];
    assert_eq!(found(&["plan"], &env), w.path("else/custom"));
    assert_eq!(
        found(&["plan", "--dir", "share/./x/../ClaudeSync/"], &env),
        w.path(SHARED)
    );
    assert_eq!(
        found(&["plan", "--dir", ""], &env),
        w.path("else/custom"),
        "an empty --dir is no --dir"
    );
}

// ---------- the scheduler ----------

#[test]
fn schedule_refuses_a_bad_request_before_it_touches_anything() {
    let w = World::new("schedule-refuse");
    for (args, message) in [
        (&["schedule"][..], "schedule needs install, remove or show"),
        (
            &["schedule", "install", "--every", "0"],
            "--every must be at least 1 hour",
        ),
        (
            &["schedule", "install", "--every", "-3"],
            "--every must be at least 1 hour",
        ),
    ] {
        let ran = w.run(args);
        assert_eq!(
            (ran.code, ran.stderr.trim(), ran.stdout.as_str()),
            (1, message, ""),
            "{args:?}"
        );
    }
}

/// A stand-in for a system program, first on the PATH of the program under test.
#[cfg(unix)]
fn fake_program(w: &World, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;

    w.write(&format!("bin/{name}"), script);
    fs::set_permissions(
        w.path(&format!("bin/{name}")),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn cron_schedule_is_installed_shown_replaced_and_removed() {
    let w = World::new("cron");
    fake_program(
        &w,
        "crontab",
        r#"#!/bin/sh
PATH=/usr/bin:/bin
table="$(dirname "$0")/crontab.txt"
case "$1" in
-l) [ -f "$table" ] || { echo "no crontab for this user" >&2; exit 1; }
    cat "$table" ;;
-) cat > "$table" ;;
*) exit 2 ;;
esac
"#,
    );
    let exe = exe();

    // No crontab yet, and no folder named: each run finds the folder itself.
    assert_eq!(
        w.run_with(&["schedule", "show"], &[("CLAUDE_SYNC_DIR", "/x")])
            .out,
        json!({"scheduled": false, "cron": []})
    );
    let done = w.run_with(&["schedule", "install"], &[("CLAUDE_SYNC_DIR", "/x")]);
    assert_eq!(
        done.out,
        json!({"installed": "cron", "triggers": "at boot and every 4 hours", "command": [exe, "auto"]})
    );
    assert_eq!(
        w.read("bin/crontab.txt"),
        format!(
            "@reboot {exe} auto >/dev/null 2>&1 # claude-sync\n0 */4 * * * {exe} auto >/dev/null 2>&1 # claude-sync\n"
        )
    );

    // Installing again replaces our two lines and keeps everyone else's.
    w.write(
        "bin/crontab.txt",
        &format!(
            "MAILTO=me\n5 4 * * * backup.sh\n{}",
            w.read("bin/crontab.txt")
        ),
    );
    let dir = w.text("share/My Sync");
    let done = w.run_with(
        &["schedule", "install", "--every", "48", "--dir", &dir],
        &[],
    );
    assert_eq!(done.out["command"], json!([exe, "auto", "--dir", dir]));
    assert_eq!(done.out["triggers"], json!("at boot and every 48 hours"));
    let table = w.read("bin/crontab.txt");
    let lines: Vec<&str> = table.lines().collect();
    assert_eq!(lines.len(), 4, "{table}");
    assert_eq!(&lines[..2], ["MAILTO=me", "5 4 * * * backup.sh"]);
    assert_eq!(
        lines[3],
        format!("0 0 */2 * * {exe} auto --dir '{dir}' >/dev/null 2>&1 # claude-sync")
    );

    let shown = w.run(&["schedule", "show"]).out;
    assert_eq!(shown["scheduled"], json!(true));
    assert_eq!(names(&shown["cron"]), &lines[2..]);

    assert_eq!(
        w.run(&["schedule", "remove"]).out,
        json!({"removed": "cron"})
    );
    assert_eq!(
        w.read("bin/crontab.txt"),
        "MAILTO=me\n5 4 * * * backup.sh\n"
    );
    assert_eq!(
        w.run(&["schedule", "show"]).out,
        json!({"scheduled": false, "cron": []})
    );

    // A crontab that refuses the new table is reported.
    fake_program(
        &w,
        "crontab",
        "#!/bin/sh\necho 'crontab: not allowed' >&2\nexit 1\n",
    );
    let ran = w.run(&["schedule", "install"]);
    assert_eq!(
        (ran.code, ran.stderr.trim()),
        (1, "crontab failed: crontab: not allowed")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn launchd_schedule_is_installed_shown_and_removed() {
    let w = World::new("launchd");
    fake_program(
        &w,
        "launchctl",
        r#"#!/bin/sh
PATH=/usr/bin:/bin
here="$(dirname "$0")"
echo "$*" >> "$here/launchctl.log"
case "$1" in
list) [ -f "$here/loaded" ] ;;
load) [ -f "$3" ] && touch "$here/loaded" ;;
unload) rm -f "$here/loaded" ;;
esac
"#,
    );
    let exe = exe();
    let home = w.text("home");
    let plist = w.text("home/Library/LaunchAgents/com.claude-sync.auto.plist");
    let run = |args: &[&str]| {
        let dir = w.text(SHARED);
        let mut all = args.to_vec();
        all.extend(["--dir", &dir]);
        w.run_with(&all, &[("HOME", &home)])
    };

    assert_eq!(
        run(&["schedule", "show"]).out,
        json!({"scheduled": false, "plist": plist})
    );
    let done = run(&["schedule", "install", "--every", "6"]);
    assert_eq!(done.code, 0, "{}", done.stderr);
    assert_eq!(
        done.out,
        json!({"installed": "launchd", "plist": plist, "triggers": "at login and every 6 hours",
                               "command": [exe, "auto", "--dir", w.text(SHARED)]})
    );
    let written = w.read("home/Library/LaunchAgents/com.claude-sync.auto.plist");
    assert!(written.contains(&format!(
        "\t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{exe}</string>\n"
    )));
    assert!(written.contains("\t<key>StartInterval</key>\n\t<integer>21600</integer>\n"));
    assert_eq!(
        w.read("bin/launchctl.log"),
        format!("list com.claude-sync.auto\nunload {plist}\nload -w {plist}\n")
    );
    assert_eq!(run(&["schedule", "show"]).out["scheduled"], json!(true));

    assert_eq!(
        run(&["schedule", "remove"]).out,
        json!({"removed": "launchd", "plist": plist})
    );
    assert!(!w.exists("home/Library/LaunchAgents/com.claude-sync.auto.plist"));
    assert_eq!(run(&["schedule", "show"]).out["scheduled"], json!(false));
    assert_eq!(
        run(&["schedule", "remove"]).code,
        0,
        "removing what is not there is fine"
    );
}

/// Registers a real task, so it runs only where asked to: in CI, on a machine that is
/// thrown away afterwards.
#[cfg(windows)]
#[test]
fn task_scheduler_schedule_is_installed_shown_and_removed() {
    if std::env::var_os("CLAUDE_SYNC_TEST_TASK_SCHEDULER").is_none() {
        eprintln!(
            "skipped: set CLAUDE_SYNC_TEST_TASK_SCHEDULER=1 to register a real scheduled task"
        );
        return;
    }
    let w = World::new("task");
    // PowerShell needs the real PATH and its modules.
    let path = std::env::var("PATH").unwrap();
    let run = |args: &[&str]| {
        let dir = w.text("share/My Sync");
        let mut all = args.to_vec();
        all.extend(["--dir", &dir]);
        let ran = w.run_with(&all, &[("PATH", &path)]);
        assert_eq!(ran.code, 0, "{args:?}: {}", ran.stderr);
        ran.out
    };
    let quiet = PathBuf::from(exe()).with_file_name("syncskillw.exe");
    assert!(
        quiet.is_file(),
        "the windowless program is built beside the other"
    );

    run(&["schedule", "remove"]);
    assert_eq!(run(&["schedule", "show"]), json!({"scheduled": false}));
    let done = run(&["schedule", "install", "--every", "6"]);
    assert_eq!(done["installed"], json!("Windows Task Scheduler"));
    assert_eq!(done["task"], json!("ClaudeSync"));
    assert_eq!(
        done["command"],
        json!([
            quiet.to_string_lossy(),
            "auto",
            "--dir",
            w.text("share/My Sync")
        ])
    );
    let triggers = done["triggers"].as_str().unwrap();
    assert!(
        triggers == "at login and every 6 hours" || triggers.starts_with("every 6 hours ("),
        "{triggers}"
    );

    let shown = run(&["schedule", "show"]);
    assert_eq!(shown["scheduled"], json!(true));
    let command = shown["command"].as_str().unwrap();
    assert_eq!(
        command,
        format!(
            "{} auto --dir \"{}\"",
            quiet.to_string_lossy(),
            w.text("share/My Sync")
        )
    );
    for key in ["state", "last_run", "last_result", "next_run"] {
        assert!(shown.get(key).is_some(), "{key} is missing from {shown}");
    }

    assert_eq!(
        run(&["schedule", "remove"]),
        json!({"removed": "Windows Task Scheduler", "task": "ClaudeSync"})
    );
    assert_eq!(run(&["schedule", "show"]), json!({"scheduled": false}));
}

/// The windowless program is the same program: it runs the unattended sync and leaves
/// the same record. (That it opens no window cannot be seen from here.)
#[test]
fn the_windowless_program_runs_the_same_sync() {
    let w = World::new("quiet");
    w.skill(SKILLS, "alpha", &[("SKILL.md", "a\n")]);
    let done = Command::new(env!("CARGO_BIN_EXE_syncskillw"))
        .args(["auto", "--dir", &w.text(SHARED)])
        .env("CLAUDE_SYNC_HOME", w.path("home"))
        .env("PATH", w.path("bin"))
        .output()
        .unwrap();
    assert_eq!(
        done.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let status = w.json("home/.claude/claude-sync-last-run.json");
    assert_eq!(
        (status["ok"].clone(), names(&status["pushed"])),
        (json!(true), vec!["alpha"])
    );
    assert_eq!(w.read(&format!("{REMOTE}/alpha/SKILL.md")), "a\n");
}
