"""Run the same steps through sync.py and the Rust binary and compare everything.

Two copies of a small world (a home folder and a shared folder) are built side by
side. Each step is done in both. After every run of the tool the two must agree on
what was printed, on the exit status, and on every file: its content, its modified
time, its permissions and whether it is a link.

Skipped unless SYNCSKILL_BIN names the binary:

    cargo build --release --manifest-path rust/Cargo.toml
    SYNCSKILL_BIN=rust/target/release/syncskill \\
        python -m unittest discover -s tests -p "test_parity.py" -v

SYNCSKILL_PARITY_SEEDS sets how many random histories are played (default 12).
"""
import hashlib
import json
import os
import random
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SYNC_PY = os.path.join(ROOT, "skills", "claude-sync", "sync.py")
BIN = os.environ.get("SYNCSKILL_BIN")
SEEDS = int(os.environ.get("SYNCSKILL_PARITY_SEEDS", "12"))
JUNCTION = 0xA0000003  # Windows reparse tag of a folder junction
T0 = 1_700_000_000  # every file a step writes gets a time counted from here

SKILLS = "home/.claude/skills"
SHARED = "share/ClaudeSync"
REMOTE = SHARED + "/skills"

FAKE_UV = r'''
import os, sys
here = os.path.dirname(os.path.abspath(__file__))
state = os.path.join(here, "uv-tools.txt")
args = sys.argv[1:]
if args[:2] == ["tool", "list"]:
    try:
        with open(state, encoding="utf-8") as fh:
            tools = [l.strip() for l in fh if l.strip()]
    except OSError:
        tools = []
    if not tools:
        print("No tools installed")
    for name in tools:
        print(name + " v1.0.0")
        print("- " + name)
elif args[:2] == ["tool", "install"] and len(args) == 3:
    name = args[2]
    if name.startswith("bad"):
        sys.stderr.write("  error: no such package: " + name + ("\n" + "x" * 70) * 6 + "\n\n")
        sys.exit(1)
    with open(state, "a", encoding="utf-8") as fh:
        fh.write(name + "\n")
    print("Installed " + name)
else:
    sys.exit(2)
'''


def can_link():
    with tempfile.TemporaryDirectory() as d:
        try:
            os.symlink(os.path.join(d, "a"), os.path.join(d, "b"))
        except (OSError, NotImplementedError):
            return False
    return True


CAN_LINK = can_link()
_stderr_encoding = []


def python_stderr_encoding():
    """The encoding Python writes messages in when stderr is a pipe, as it is here.

    UTF-8 on most systems, the system's code page on Windows. sync.py is run with -I,
    so this asks a Python run the same way.
    """
    if not _stderr_encoding:
        r = subprocess.run([sys.executable, "-I", "-c", "import sys; print(sys.stderr.encoding)"],
                           capture_output=True, timeout=60)
        _stderr_encoding.append(r.stdout.decode("ascii").strip() or "utf-8")
    return _stderr_encoding[0]


def rooted(text, root, in_json=False):
    """`text` with {ROOT} swapped for a world's root, written as this system writes paths.

    "{ROOT}/home" becomes the home folder exactly as the tool is told it (with a
    backslash on Windows), which is what the tool looks for in an MCP server's settings.
    Inside JSON text the path is escaped as JSON escapes it.
    """
    below = root + os.sep
    if in_json:
        root, below = json.dumps(root)[1:-1], json.dumps(below)[1:-1]
    return text.replace("{ROOT}/", below).replace("{ROOT}", root)


class World:
    """One home folder and one shared folder, and the tool that works on them."""

    def __init__(self, root, tool):
        self.root = root
        self.tool = tool
        for d in ("home/.claude/skills", "share", "else", "bin", "nobin"):
            os.makedirs(self.path(d))
        self.has_uv = False

    def path(self, rel):
        return os.path.join(self.root, *rel.split("/"))

    def run(self, args, env=None, cwd=None):
        full = dict(os.environ)
        for name in ("CLAUDE_SYNC_DIR", "OneDrive", "ONEDRIVE"):
            full.pop(name, None)
        full["CLAUDE_SYNC_HOME"] = self.path("home")
        full["PATH"] = self.path("bin" if self.has_uv else "nobin")
        for name, value in (env or {}).items():
            full[name] = value.replace("{ROOT}", self.root)
        args = [a.replace("{ROOT}", self.root) for a in args]
        r = subprocess.run(self.tool + args, capture_output=True, env=full,
                           cwd=self.path(cwd) if cwd else self.root, timeout=300)
        # As they came: the line ends are part of what is compared, and the two tools
        # do not write their messages in the same encoding.
        return r.returncode, r.stdout.decode("utf-8"), r.stderr

    # ---------- what the comparison looks at ----------

    def clean(self, text):
        """Text with everything that may differ between the two worlds taken out."""
        for root in (self.root, json.dumps(self.root)[1:-1]):
            text = text.replace(root, "<ROOT>")
            if os.name == "nt":  # the state file keys are lower case there
                text = text.replace(root.lower(), "<ROOT>")
        text = re.sub(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d", "<RUN_AT>", text)
        text = re.sub(r'("(?:manifest_)?updated": )"\d{4}-\d\d-\d\d"', r'\1"<DATE>"', text)
        return re.sub(r"(\.backup(?:/|\\\\))\d{8}-\d{6}", r"\1<STAMP>", text)

    def snapshot(self, folder_times=False):
        """Every file, folder and link in this world, by path under its root."""
        seen = {}
        backups = {}
        for top in ("home", "share", "else"):
            for folder, dirs, files in os.walk(self.path(top)):
                for name in dirs + files:
                    full = os.path.join(folder, name)
                    rel = os.path.relpath(full, self.root).replace(os.sep, "/")
                    m = re.match(r"share/ClaudeSync/\.backup/([^/]+)(?:/([^/]+)(?:/([^/]+)(/.*)?)?)?$", rel)
                    if m and m.group(3):
                        stamp, side, skill, rest = m.groups()
                        base, _, n = skill.partition(".")
                        key = (side, base)
                        backups.setdefault(key, {}).setdefault((stamp, int(n or 0)), {})[rest or ""] = \
                            self.describe(full, True, folder_times)
                    elif not m:
                        timed = "/skills/" in rel or rel.startswith("else/")
                        seen[rel] = self.describe(full, timed, folder_times and "/skills/" in rel)
        for (side, base), copies in backups.items():
            # in the order they were made, whatever second each run fell in
            for i, when in enumerate(sorted(copies)):
                for rest, what in copies[when].items():
                    seen["backup/%s/%s/#%d%s" % (side, base, i, rest)] = what
        return seen

    def describe(self, full, timed, folder_time=False):
        st = os.lstat(full)
        mode = stat.S_IMODE(st.st_mode) if os.name != "nt" else None
        if os.path.islink(full):
            return ("link", self.clean(os.readlink(full)), os.path.exists(full))
        if getattr(st, "st_reparse_tag", 0) == JUNCTION:
            return ("junction", os.path.exists(full))
        if stat.S_ISDIR(st.st_mode):
            return ("folder", mode, st.st_mtime_ns if folder_time else None)
        with open(full, "rb") as fh:
            data = fh.read()
        try:
            content = self.clean(data.decode("utf-8"))
        except UnicodeDecodeError:
            content = hashlib.sha256(data).hexdigest()
        return ("file", mode, content, st.st_mtime_ns if timed else None)


@unittest.skipUnless(BIN, "set SYNCSKILL_BIN to the syncskill binary to compare it with sync.py")
class ParityCase(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        base = os.path.realpath(tmp.name)
        self.worlds = [World(os.path.join(base, "py"), [sys.executable, "-I", SYNC_PY]),
                       World(os.path.join(base, "rs"), [os.path.abspath(BIN)])]
        self.clock = 0
        self.history = []
        self.folder_times = False  # compare the modified times of folders too

    # ---------- steps, done in both worlds ----------

    def tick(self):
        self.clock += 61
        return T0 + self.clock

    def each(self, step):
        for w in self.worlds:
            step(w)

    def write(self, rel, text, when=None, mode=None, in_json=False):
        """A file with the given text. `when` is its modified time, by default the next tick."""
        when = self.tick() if when is None else when
        self.history.append("write %s" % rel)

        def step(w):
            data = rooted(text, w.root, in_json) if isinstance(text, str) else text
            data = data.encode("utf-8") if isinstance(data, str) else data
            path = w.path(rel)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            if os.path.lexists(path) and not os.path.isdir(path):
                os.chmod(path, 0o644) if not os.path.islink(path) else None
            with open(path, "wb") as fh:
                fh.write(data)
            os.utime(path, (when, when))
            if mode is not None:
                os.chmod(path, mode)
        self.each(step)

    def skill(self, root, name, files):
        for rel, text in files.items():
            self.write("%s/%s/%s" % (root, name, rel), text)

    def local(self, name, files=None):
        self.skill(SKILLS, name, files or {"SKILL.md": "# %s\n" % name})

    def remote(self, name, files=None):
        self.skill(REMOTE, name, files or {"SKILL.md": "# %s\n" % name})

    def as_json(self, rel, data):
        self.write(rel, json.dumps(data), in_json=True)

    def remove(self, rel):
        self.history.append("remove %s" % rel)

        def step(w):
            path = w.path(rel)
            if os.path.islink(path) or os.path.isfile(path):
                os.remove(path)
            elif os.path.isdir(path):
                shutil.rmtree(path)
        self.each(step)

    def mkdir(self, rel):
        self.history.append("mkdir %s" % rel)
        self.each(lambda w: os.makedirs(w.path(rel), exist_ok=True))

    def link(self, target, rel):
        """A link at `rel` to `target`, both given from the root of the world."""
        if not CAN_LINK:
            self.skipTest("cannot make symbolic links here")
        self.history.append("link %s -> %s" % (rel, target))

        def step(w):
            path, to = w.path(rel), w.path(target)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            os.symlink(to, path, target_is_directory=os.path.isdir(to))
        self.each(step)

    def junction(self, target, rel):
        """A Windows junction at `rel` to the folder `target`."""
        self.history.append("junction %s -> %s" % (rel, target))

        def step(w):
            os.makedirs(os.path.dirname(w.path(rel)), exist_ok=True)
            subprocess.run(["cmd", "/c", "mklink", "/J", w.path(rel), w.path(target)],
                           check=True, capture_output=True)
        self.each(step)

    def touch_folder(self, rel, when):
        """Set a folder's own modified time."""
        self.history.append("touch %s" % rel)
        self.each(lambda w: os.utime(w.path(rel), (when, when)))

    def age(self, rel, seconds):
        """Set a file's or folder's own modified time to `seconds` before now."""
        when = int(time.time()) - seconds
        self.history.append("age %s by %s" % (rel, seconds))
        self.each(lambda w: os.utime(w.path(rel), (when, when)))

    def uv(self, tools=None):
        """Put a stand-in for uv on the PATH, or take it away with tools=None."""
        self.history.append("uv %r" % (tools,))

        def step(w):
            w.has_uv = tools is not None
            if tools is None:
                return
            with open(w.path("bin/fake_uv.py"), "w", encoding="utf-8") as fh:
                fh.write(FAKE_UV)
            with open(w.path("bin/uv-tools.txt"), "w", encoding="utf-8") as fh:
                fh.write("".join(t + "\n" for t in tools))
            if os.name == "nt":
                with open(w.path("bin/uv.cmd"), "w", encoding="utf-8") as fh:
                    fh.write('@"%s" -I "%%~dp0fake_uv.py" %%*\n' % sys.executable)
            else:
                with open(w.path("bin/uv"), "w", encoding="utf-8") as fh:
                    fh.write('#!/bin/sh\nexec "%s" -I "%s" "$@"\n' % (sys.executable, w.path("bin/fake_uv.py")))
                os.chmod(w.path("bin/uv"), 0o755)
        self.each(step)

    # ---------- running the tool and comparing ----------

    def sync(self, *args, dir=True, env=None, cwd=None):
        """Run the tool in both worlds and compare. Returns (exit status, parsed output)."""
        args = list(args) + (["--dir", "{ROOT}/" + SHARED] if dir else [])
        self.history.append("run " + " ".join(args))
        (code, out, err), (code2, out2, err2) = [self.run_in(w, args, env, cwd) for w in self.worlds]
        py, rs = self.worlds
        # sync.py writes its messages in Python's encoding for a pipe, with what that
        # cannot hold escaped. The binary writes UTF-8. Read each as it was written,
        # then put the binary's message the way Python would have.
        encoding = python_stderr_encoding()
        err = err.decode(encoding, "replace")
        err2 = err2.decode("utf-8", "replace").encode(encoding, "backslashreplace").decode(encoding)
        where = "\n  ".join(["after:"] + self.history[-12:])
        self.assertEqual(code2, code, "exit status\n%s\nsync.py: %s\nbinary: %s" % (where, err, err2))
        self.assertEqual(rs.clean(out2), py.clean(out), "output\n" + where)
        if code == 1 and "Traceback" not in err:
            self.assertEqual(rs.clean(err2), py.clean(err), "message\n" + where)
        elif code != 0:
            self.assertTrue(err2.strip(), "the binary gave no message\n" + where)
        self.same_files(where)
        return code, (json.loads(out) if out.strip() else None)

    def run_in(self, world, args, env, cwd):
        # A run names its backup folder after the second it starts in and reports the
        # folder whenever it exists, so it must not start in a second an earlier run used.
        backups = os.path.join(world.path(SHARED), ".backup")
        while os.path.isdir(os.path.join(backups, time.strftime("%Y%m%d-%H%M%S"))):
            time.sleep(0.02)
        return world.run(args, env, cwd)

    def same_files(self, where=""):
        a, b = [w.snapshot(self.folder_times) for w in self.worlds]
        if a != b:
            lines = []
            for rel in sorted(set(a) | set(b)):
                if a.get(rel) != b.get(rel):
                    lines.append("%s\n    sync.py: %r\n    binary:  %r" % (rel, a.get(rel), b.get(rel)))
            self.fail("%d paths differ\n%s\n%s" % (len(lines), where, "\n".join(lines[:12])))

    def sync_all(self):
        return self.sync("apply", "--push", "all", "--pull", "all")[1]

    def plan(self):
        return self.sync("plan")[1]

    def read(self, rel):
        with open(self.worlds[0].path(rel), encoding="utf-8", newline="") as fh:
            return fh.read()


class SkillParity(ParityCase):
    def test_first_sync_in_both_directions(self):
        self.local("alpha", {"SKILL.md": "a\n", "scripts/run.py": "print(1)\n", "ref/deep/x.md": "x\n"})
        self.remote("beta", {"SKILL.md": "b\n", "data.bin": b"\x00\xff\xfe binary \x80"})
        p = self.plan()
        self.assertEqual((p["skills"]["push"], p["skills"]["pull"]), (["alpha"], ["beta"]))
        done = self.sync_all()
        self.assertEqual((done["pushed"], done["pulled"]), (["alpha"], ["beta"]))
        self.assertEqual(self.plan()["skills"]["identical"], 2)

    def test_first_run_creates_the_shared_folder(self):
        self.local("alpha")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])
        self.sync("manifest")
        self.sync("status")

    def test_three_way(self):
        for name in ("mine", "theirs", "both", "same"):
            self.local(name, {"SKILL.md": "v1\n", "notes.md": "n\n"})
        self.sync_all()
        self.write(SKILLS + "/mine/SKILL.md", "v2 local\n")
        self.write(REMOTE + "/theirs/SKILL.md", "v2 remote\n")
        self.write(SKILLS + "/both/SKILL.md", "v2 local\n")
        self.write(REMOTE + "/both/SKILL.md", "v2 remote\n")
        p = self.plan()["skills"]
        self.assertEqual((p["push"], p["pull"], [c["name"] for c in p["conflicts"]]),
                         (["mine"], ["theirs"], ["both"]))
        self.assertEqual(p["conflicts"][0]["newer"], "remote")
        done = self.sync_all()
        self.assertEqual((done["pushed"], done["pulled"]), (["mine"], ["theirs"]))
        self.assertIn("backup", done)
        self.assertEqual([c["name"] for c in self.plan()["skills"]["conflicts"]], ["both"])
        self.sync("apply", "--pull", "both")
        self.assertEqual(self.read(SKILLS + "/both/SKILL.md"), "v2 remote\n")
        self.assertEqual(self.plan()["skills"]["identical"], 4)

    def test_conflict_settled_by_pushing(self):
        self.local("both", {"SKILL.md": "v1\n"})
        self.sync_all()
        self.write(REMOTE + "/both/SKILL.md", "remote\n")
        self.write(SKILLS + "/both/SKILL.md", "local\n")
        self.assertEqual(self.plan()["skills"]["conflicts"][0]["newer"], "local")
        self.sync("apply", "--push", "both")
        self.assertEqual(self.read(REMOTE + "/both/SKILL.md"), "local\n")

    def test_no_recorded_state_means_conflict(self):
        self.local("alpha", {"SKILL.md": "local\n"})
        self.remote("alpha", {"SKILL.md": "remote\n"})
        self.assertEqual(len(self.plan()["skills"]["conflicts"]), 1)
        self.assertEqual(self.sync_all(), {"pushed": [], "pulled": []})

    def test_files_added_removed_and_swapped(self):
        self.local("alpha", {"SKILL.md": "v1\n", "old.md": "old\n", "thing": "a file\n",
                             "lib/a.py": "a\n", "lib/sub/b.py": "b\n", "gone/x.md": "x\n"})
        self.sync_all()
        self.remove(SKILLS + "/alpha/old.md")
        self.remove(SKILLS + "/alpha/gone")
        self.remove(SKILLS + "/alpha/thing")
        self.write(SKILLS + "/alpha/thing/inside.md", "now a folder\n")
        self.remove(SKILLS + "/alpha/lib")
        self.write(SKILLS + "/alpha/lib", "now a file\n")
        self.write(SKILLS + "/alpha/new/deep/er.md", "new\n")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])
        self.assertEqual(self.plan()["skills"]["identical"], 1)

    def test_empty_folders_and_empty_files(self):
        self.local("alpha", {"SKILL.md": "", "empty.md": ""})
        self.mkdir(SKILLS + "/alpha/hollow/inner")
        self.sync_all()
        self.remove(SKILLS + "/alpha/hollow")
        self.write(SKILLS + "/alpha/SKILL.md", "x")
        self.sync_all()

    def test_names_outside_ascii_and_their_order(self):
        names = ["Zed.md", "a.md", "_x.md", "\u00e9t\u00e9.md", "sp ace.md", "\u65e5\u672c.md",
                 "B/c.md", "b/C.md", "a.d/x.md", "a/x.md", "\U0001f600.md", "~.md", "\uff21.md",
                 "a-b/x.md", "a b/x.md", "A.md", "a.md.bak", "\U0001f600/\uff21.md"]
        self.local("\u00fcn\u00ef code", dict({"SKILL.md": "s\n"}, **{n: n + "\n" for n in names}))
        self.remote("Zulu", {"SKILL.md": "z\n"})
        self.remote("alpha", {"SKILL.md": "a\n"})
        self.sync_all()
        self.write(REMOTE + "/\u00fcn\u00ef code/\u00e9t\u00e9.md", "chang\u00e9\n")
        self.write(SKILLS + "/\u00fcn\u00ef code/a.md", "changed\n")
        self.plan()
        self.sync("apply", "--push", "\u00fcn\u00ef code")

    def test_folders_keep_their_times(self):
        self.folder_times = True
        self.local("alpha", {"SKILL.md": "v1\n", "lib/a.py": "a\n", "lib/sub/b.py": "b\n", "ref/c.md": "c\n"})
        for i, rel in enumerate(["/lib/sub", "/lib", "/ref", ""]):
            self.touch_folder(SKILLS + "/alpha" + rel, T0 + 5 + 2 * i)
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])
        py = self.worlds[0]
        self.assertEqual(int(os.stat(py.path(REMOTE + "/alpha/lib")).st_mtime), T0 + 7)
        self.write(REMOTE + "/alpha/SKILL.md", "v2 remote\n")
        self.assertEqual(self.sync_all()["pulled"], ["alpha"])

    @unittest.skipIf(os.name == "nt", "Windows has no permission bits to keep")
    def test_permissions_are_kept(self):
        self.local("alpha", {"SKILL.md": "s\n"})
        self.write(SKILLS + "/alpha/run.sh", "#!/bin/sh\n", mode=0o755)
        self.write(SKILLS + "/alpha/secret.md", "s\n", mode=0o600)
        self.write(SKILLS + "/alpha/locked.md", "l\n", mode=0o444)
        self.sync_all()
        self.write(SKILLS + "/alpha/SKILL.md", "v2\n")
        self.sync_all()
        self.write(REMOTE + "/alpha/locked.md", "l2\n", mode=0o444)
        self.sync_all()

    def test_named_skills_and_bad_requests(self):
        self.local("alpha")
        self.local("beta")
        self.remote("gamma")
        self.sync("apply", "--push", " alpha , ,beta ")
        for args in (["--push", "nope"], ["--pull", "nope"], ["--push", "../x,a/b"],
                     ["--push", "alpha", "--pull", "alpha,gamma"], ["--pull", ".."], ["--push", "C:x"]):
            self.assertEqual(self.sync("apply", *args)[0], 1, args)
        self.assertEqual(self.sync("apply")[1], {"pushed": [], "pulled": []})
        self.sync("apply", "--push", "", "--pull", "all")

    def test_something_in_the_way(self):
        self.remote("alpha")
        self.write(SKILLS + "/alpha", "a file where the skill goes\n")
        self.assertEqual(self.sync("apply", "--pull", "alpha")[0], 1)
        self.local("beta", {"SKILL.md": "v1\n", "lib/a.py": "a\n", "lib/node_modules/m.js": "m\n"})
        self.sync_all()
        self.remove(REMOTE + "/beta/lib")
        self.write(REMOTE + "/beta/lib", "a file now\n")
        self.assertEqual(self.sync("apply", "--pull", "beta")[0], 1)
        self.plan()

    def test_same_skill_backed_up_more_than_once(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.sync_all()
        for i in range(3):
            self.write(SKILLS + "/alpha/SKILL.md", "v%d\n" % (i + 2))
            self.sync("apply", "--push", "alpha")
            self.write(REMOTE + "/alpha/SKILL.md", "r%d\n" % i)
            self.sync("apply", "--pull", "alpha")


class LeftAloneParity(ParityCase):
    IGNORED = {".git/HEAD": "ref\n", ".git/objects/ab/cd": "blob", "node_modules/m/index.js": "m\n",
               ".venv/pyvenv.cfg": "v\n", "__pycache__/x.cpython-312.pyc": "c", "scripts/y.pyc": "c",
               "scripts/__pycache__/z.pyc": "c", "scripts/.git": "gitdir: elsewhere\n"}

    def test_ignored_entries_survive_a_pull_and_never_travel(self):
        self.local("alpha", dict({"SKILL.md": "v1\n", "scripts/run.py": "r\n"}, **self.IGNORED))
        p = self.plan()
        self.sync_all()
        self.assertEqual(self.plan()["skills"]["identical"], 1)
        self.write(REMOTE + "/alpha/SKILL.md", "v2 remote\n")
        self.remove(REMOTE + "/alpha/scripts")
        self.assertEqual(self.sync_all()["pulled"], ["alpha"])
        self.assertEqual(self.read(SKILLS + "/alpha/.git/HEAD"), "ref\n")
        self.assertEqual(self.read(SKILLS + "/alpha/scripts/.git"), "gitdir: elsewhere\n")
        self.assertEqual(self.plan()["skills"]["identical"], 1, p)

    def test_ignored_entries_in_the_shared_copy_stay(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.remote("alpha", dict({"SKILL.md": "v1\n"}, **self.IGNORED))
        self.sync_all()
        self.write(SKILLS + "/alpha/SKILL.md", "v2\n")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])

    def test_names_that_only_look_ignored(self):
        self.local("alpha", {"SKILL.md": "s\n", ".gitignore": "x\n", "git/x": "x\n", ".GIT/x": "x\n",
                             "x.pyc.txt": "x\n", "venv/x": "x\n", "folder.pyc/x.py": "x\n", ".pyc": "x\n"})
        self.sync_all()
        self.plan()


class LinkParity(ParityCase):
    def setUp(self):
        super().setUp()
        self.write("else/common/a.py", "a v1\n")
        self.write("else/common/sub/b.py", "b v1\n")
        self.write("else/common/.git/HEAD", "ref\n")
        self.write("else/notes.md", "notes v1\n")

    def test_links_are_read_through(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.link("else/common", SKILLS + "/alpha/lib")
        self.link("else/notes.md", SKILLS + "/alpha/notes.md")
        self.link("else/missing", SKILLS + "/alpha/gone")
        self.link(SKILLS + "/alpha", SKILLS + "/alpha/loop")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])
        self.assertEqual(self.plan()["skills"]["identical"], 1)
        self.write("else/common/a.py", "a v2\n")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])

    def test_pull_keeps_links_that_still_match(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.link("else/common", SKILLS + "/alpha/lib")
        self.link("else/notes.md", SKILLS + "/alpha/notes.md")
        self.sync_all()
        self.write(REMOTE + "/alpha/SKILL.md", "v2 remote\n")
        self.assertEqual(self.sync_all(), {"pushed": [], "pulled": ["alpha"],
                                           "backup": self.sync_all_backup()})

    def sync_all_backup(self):
        """The backup folder the last run reported, read back from the shared folder."""
        stamps = sorted(os.listdir(self.worlds[0].path(SHARED + "/.backup")))
        return os.path.join(self.worlds[0].path(SHARED + "/.backup"), stamps[-1])

    def test_pull_replaces_links_whose_content_changed(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.link("else/common", SKILLS + "/alpha/lib")
        self.link("else/notes.md", SKILLS + "/alpha/notes.md")
        self.sync_all()
        self.write(REMOTE + "/alpha/lib/a.py", "a v2 remote\n")
        self.remove(REMOTE + "/alpha/lib/sub")
        self.write(REMOTE + "/alpha/notes.md", "notes v2 remote\n")
        done = self.sync_all()
        self.assertEqual(done["unlinked"], ["alpha/notes.md", "alpha/lib"])
        self.assertEqual(self.read("else/common/a.py"), "a v1\n")
        self.assertEqual(self.read("else/notes.md"), "notes v1\n")

    def test_links_gone_from_the_shared_copy(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.link("else/common", SKILLS + "/alpha/lib")
        self.link("else/notes.md", SKILLS + "/alpha/notes.md")
        self.sync_all()
        self.remove(REMOTE + "/alpha/lib")
        self.remove(REMOTE + "/alpha/notes.md")
        self.write(REMOTE + "/alpha/lib", "a file now\n")
        done = self.sync_all()
        self.assertEqual(sorted(done["unlinked"]), ["alpha/lib", "alpha/notes.md"])

    def test_broken_links_give_way(self):
        self.remote("alpha", {"SKILL.md": "v1\n", "gone": "a real file\n", "dir/x.md": "x\n"})
        self.link("else/missing", SKILLS + "/alpha")
        self.assertEqual(self.sync("apply", "--pull", "alpha")[1]["unlinked"], ["alpha"])
        self.remote("beta", {"SKILL.md": "v1\n", "gone": "a real file\n", "dir/x.md": "x\n"})
        self.local("beta", {"SKILL.md": "v0\n"})
        self.link("else/missing", SKILLS + "/beta/gone")
        self.link("else/missing", SKILLS + "/beta/dir")
        done = self.sync("apply", "--pull", "beta")[1]
        self.assertEqual(done["unlinked"], ["beta/gone", "beta/dir"])

    def test_skill_folder_that_is_a_link(self):
        self.write("else/code/alpha/SKILL.md", "v1\n")
        self.write("else/code/alpha/ref/a.md", "a\n")
        self.write("else/code/alpha/.git/HEAD", "ref\n")
        self.link("else/code/alpha", SKILLS + "/alpha")
        self.sync_all()
        self.write(REMOTE + "/alpha/SKILL.md", "v2 remote\n")
        self.remove(REMOTE + "/alpha/ref/a.md")
        self.assertEqual(self.sync_all()["pulled"], ["alpha"])
        self.assertEqual(self.read("else/code/alpha/.git/HEAD"), "ref\n")

    @unittest.skipUnless(os.name == "nt", "junctions are a Windows thing")
    def test_junctions_count_as_links(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.junction("else/common", SKILLS + "/alpha/lib")
        self.junction("else/common/sub", SKILLS + "/alpha/keep")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])
        self.assertEqual(self.plan()["skills"]["identical"], 1)
        self.write(REMOTE + "/alpha/lib/a.py", "a v2 remote\n")
        done = self.sync_all()
        self.assertEqual(done["unlinked"], ["alpha/lib"])
        self.assertEqual(self.read("else/common/a.py"), "a v1\n")
        self.assertEqual(self.read("else/common/.git/HEAD"), "ref\n")
        self.junction("else/common", SKILLS + "/beta")
        self.write("else/common/SKILL.md", "a skill behind a junction\n")
        self.assertEqual(self.sync_all()["pushed"], ["beta"])
        self.write(REMOTE + "/beta/a.py", "a v3 remote\n")
        self.assertEqual(self.sync_all()["pulled"], ["beta"])
        self.assertEqual(self.read("else/common/a.py"), "a v3 remote\n")

    def test_links_into_the_shared_copy(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.remote("alpha", {"SKILL.md": "v1\n", "lib/a.py": "a\n", "notes.md": "notes\n"})
        self.link(REMOTE + "/alpha/lib", SKILLS + "/alpha/lib")
        self.link(REMOTE + "/alpha/notes.md", SKILLS + "/alpha/notes.md")
        self.sync_all()
        self.write(SKILLS + "/alpha/SKILL.md", "v2\n")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])
        self.write(REMOTE + "/alpha/SKILL.md", "v3 remote\n")
        self.assertEqual(self.sync_all()["pulled"], ["alpha"])
        self.remote("beta", {"SKILL.md": "b\n", "x/y.md": "y\n"})
        self.link(REMOTE + "/beta", SKILLS + "/beta")
        self.sync("apply", "--push", "beta")
        self.sync("apply", "--pull", "beta")
        self.assertEqual(self.read(REMOTE + "/beta/x/y.md"), "y\n")


class ManifestParity(ParityCase):
    SERVERS = {
        "gh": {"type": "stdio", "command": "{ROOT}/home/bin/gh-mcp", "args": ["--root", "{ROOT}/home/data", "-v"],
               "env": {"GH_TOKEN": "s3cr3t", "MODE": "prod"}},
        "remote": {"type": "http", "url": "https://example.com/mcp", "headers": {"Authorization": "Bearer abc"}},
        "plain": {"command": "npx", "args": ["-y", "pkg"], "env": {}, "timeout": 30000, "nested": {"b": [1, 2.5, None, True]}},
        "caf\u00e9 \U0001f600": {"command": "{ROOT}/home/\u00e9t\u00e9/x \"quoted\" \\ back", "args": []},
    }

    def mcp(self, servers, **more):
        self.as_json("home/.claude.json", dict({"mcpServers": servers}, **more))

    def manifest(self, **fields):
        m = {"mcp": {}, "uv_tools": [], "account_plugins": [], "connectors": []}
        m.update(fields)
        self.as_json(SHARED + "/manifest.json", m)

    def test_manifest_is_built_without_secrets_or_home(self):
        self.mcp(self.SERVERS, projects={"x": 1})
        self.uv(["ruff", "black"])
        code, out = self.sync("manifest", "--plugins", "legal, marketing,legal", "--connectors", "Gmail,Notion")
        self.assertEqual(out["added"]["mcp"], list(self.SERVERS))
        text = self.read(SHARED + "/manifest.json")
        self.assertNotIn("s3cr3t", text)
        self.assertNotIn("Bearer", text)
        for root in (self.worlds[0].root, json.dumps(self.worlds[0].root)[1:-1]):
            self.assertNotIn(root, text)
        self.assertIn('"{HOME}/bin/gh-mcp"', text)
        self.sync("manifest", "--plugins", "all", "--connectors", "Slack")
        p = self.plan()
        self.assertEqual(p["mcp"], {"missing_here": [], "not_in_manifest": [], "differs_from_manifest": []})

    def test_another_machine_reads_the_manifest(self):
        shared = {"gh": {"type": "stdio", "command": "{HOME}/bin/gh", "args": ["serve", "{HOME}"],
                         "env": {"TOKEN": "<SET_ME>", "REGION": "<SET_ME>", "MODE": "kept"},
                         "headers": {"Authorization": "<SET_ME>"}},
                  "fs": {"command": "npx", "args": ["fs"]},
                  "same": {"command": "x", "env": {"K": "<SET_ME>"}, "n": 1.0, "flag": 1},
                  "differs": {"command": "x", "args": ["a"]}}
        self.manifest(mcp=shared, uv_tools=["ruff", "black"], account_plugins=["legal"],
                      connectors=["Gmail"], updated="2026-01-02", extra={"kept": True})
        self.mcp({"same": {"env": {"K": "real secret"}, "command": "x", "n": 1, "flag": True},
                  "differs": {"command": "x", "args": ["a", "--other"]},
                  "only here": {"command": "y"}})
        self.uv(["ruff", "mypy"])
        p = self.plan()
        self.assertEqual([m["name"] for m in p["mcp"]["missing_here"]], ["fs", "gh"])
        self.assertEqual(p["mcp"]["missing_here"][1]["needs_values"],
                         ["env.TOKEN", "env.REGION", "headers.Authorization"])
        self.assertEqual(p["mcp"]["differs_from_manifest"], ["differs"])
        self.assertEqual(p["uv"], {"uv_installed": True, "missing_here": ["black"], "not_in_manifest": ["mypy"]})
        self.sync("manifest")
        self.assertEqual(self.plan()["mcp"]["not_in_manifest"], [])

    def test_numbers_are_rewritten_the_same_way(self):
        odd = "[1.50, 1E5, -0, 1e-7, 1e22, 0.1, 123456789012345678901234567890, -0.0, 5e-324, 1.0, 100, 1e16, 2.5e-5]"
        self.write("home/.claude.json", '{"mcpServers": {"n": {"command": "x", "odd": %s, "t": 30000}}}' % odd)
        self.sync("manifest")
        text = self.read(SHARED + "/manifest.json")
        for written in ("1.5,", "100000.0,", "1e-07,", "1e+22,", "123456789012345678901234567890,", "-0.0,", "1e+16,"):
            self.assertIn(written, text)
        self.assertEqual(self.plan()["mcp"]["differs_from_manifest"], [])
        # the same values spelled another way are still the same settings
        same = "[1.5, 100000, 0, 0.0000001, 1E+22, 1e-1, 123456789012345678901234567890, 0, 5e-324, 1, 1e2, 10000000000000000, 0.000025]"
        self.write(SHARED + "/manifest.json",
                   '{"mcp": {"n": {"t": 3e4, "odd": %s, "command": "x"}, "m": {"command": "y", "v": [2.50, 3E2, 1e-5]}}}' % same)
        p = self.plan()
        self.assertEqual(p["mcp"]["differs_from_manifest"], [])
        self.assertEqual(p["mcp"]["missing_here"][0]["config"]["v"], [2.5, 300.0, 1e-05])
        self.write("home/.claude.json", '{"mcpServers": {"n": {"command": "x", "odd": %s, "t": 30001}}}' % odd)
        self.assertEqual(self.plan()["mcp"]["differs_from_manifest"], ["n"])
        self.sync("manifest")

    def test_no_uv_and_no_files(self):
        self.plan()
        self.sync("manifest")
        self.manifest(uv_tools=["ruff"])
        self.assertEqual(self.plan()["uv"], {"uv_installed": False, "missing_here": ["ruff"], "not_in_manifest": []})

    def test_files_that_are_not_json(self):
        self.write("home/.claude.json", "{oops")
        self.write(SHARED + "/manifest.json", "{nope")
        self.write("home/.claude/claude-sync-state.json", "[1, 2")
        self.local("alpha")
        self.plan()
        self.sync_all()
        self.sync("manifest")

    def test_mcp_servers_that_are_null_or_absent(self):
        self.as_json("home/.claude.json", {"mcpServers": None})
        self.plan()
        self.as_json("home/.claude.json", {"projects": {}})
        self.sync("manifest")


class AutoParity(ParityCase):
    def machine_file(self, name):
        (machine,) = os.listdir(self.worlds[0].path(SHARED + "/machines"))
        return "%s/machines/%s/%s" % (SHARED, machine, name)

    def test_clean_run_then_a_quiet_one(self):
        self.local("alpha")
        self.remote("old")
        self.as_json("home/.claude.json", {"mcpServers": {"gh": {"command": "x", "env": {"T": "s"}}}})
        self.uv(["ruff"])
        code, st = self.sync("auto")
        self.assertEqual((code, st["ok"], st["pushed"], st["pulled"]), (0, True, ["alpha"], ["old"]))
        self.assertEqual(st["manifest_added"], {"mcp": ["gh"], "uv_tools": ["ruff"]})
        code, st = self.sync("auto")
        self.assertEqual((st["pushed"], st["pulled"], st["manifest_added"]), ([], [], {}))
        self.assertEqual(len(self.read(self.machine_file("sync.log")).splitlines()), 2)
        self.sync("status")

    def test_fresh_shared_skills_wait(self):
        self.remote("old")
        self.remote("fresh")
        self.age(REMOTE + "/fresh/SKILL.md", 20)
        code, st = self.sync("auto")
        self.assertEqual((st["pulled"], st["settling"]), (["old"], ["fresh"]))
        self.assertEqual(self.plan()["skills"]["pull"], ["fresh"])

    def test_conflicts_and_mcp_servers_need_you(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.sync("auto")
        self.write(SKILLS + "/alpha/SKILL.md", "local\n")
        self.write(REMOTE + "/alpha/SKILL.md", "remote\n")
        self.as_json(SHARED + "/manifest.json", {"mcp": {"gh": {"command": "x"}, "d": {"command": "1"}}})
        self.as_json("home/.claude.json", {"mcpServers": {"d": {"command": "2"}, "mine": {"command": "m"}}})
        code, st = self.sync("auto")
        self.assertEqual((code, st["needs_you"], st["mcp_to_add"], st["mcp_differs"]), (0, True, ["gh"], ["d"]))
        self.assertTrue(self.read(self.machine_file("sync.log")).rstrip().endswith("needs /claude-sync"))

    def test_uv_tools_are_installed_or_reported(self):
        self.as_json(SHARED + "/manifest.json", {"uv_tools": ["ruff", "badtool", "black"]})
        code, st = self.sync("auto")
        self.assertEqual((code, st["ok"], len(st["uv_failed"])), (0, False, 3))
        self.uv([])
        code, st = self.sync("auto")
        self.assertEqual((st["uv_installed"], st["ok"], st["needs_you"]), (["black", "ruff"], False, True))
        self.assertEqual(len(st["uv_failed"]), 1)
        self.assertLessEqual(len(st["uv_failed"][0]), len("badtool: ") + 300)
        code, st = self.sync("auto")
        self.assertEqual(st["uv_installed"], [])

    def test_lock_held_stale_and_released(self):
        self.local("alpha")
        self.write("home/.claude/claude-sync.lock", "999")
        self.age("home/.claude/claude-sync.lock", 29 * 60)
        code, st = self.sync("auto")
        self.assertEqual((code, st["error"]), (1, "another sync is running"))
        self.age("home/.claude/claude-sync.lock", 31 * 60)
        code, st = self.sync("auto")
        self.assertEqual((code, st["pushed"]), (0, ["alpha"]))
        self.assertFalse(os.path.exists(self.worlds[1].path("home/.claude/claude-sync.lock")))

    def test_unreachable_folder_is_reported_not_created(self):
        code, st = self.sync("auto", "--dir", "{ROOT}/no-such-drive/ClaudeSync", dir=False)
        self.assertEqual(code, 1)
        self.assertIn("sync folder not reachable", st["error"])
        self.assertFalse(os.path.exists(self.worlds[1].path("no-such-drive")))

    def test_error_inside_the_run_is_recorded(self):
        self.local("alpha")
        self.sync("auto")
        self.remote("beta", {"SKILL.md": "b\n"})
        self.write(SKILLS + "/beta", "in the way\n")
        code, st = self.sync("auto")
        self.assertEqual(code, 1)
        self.assertIn("is in the way", st["error"])
        self.sync("status")

    def test_old_backups_are_pruned(self):
        self.local("alpha", {"SKILL.md": "v1\n"})
        self.sync("auto")
        for name, days in (("20250101-000000", 45), ("20260101-000000", 5), (".hidden", 400)):
            self.write("%s/.backup/%s/local/alpha/SKILL.md" % (SHARED, name), "x")
            self.age("%s/.backup/%s" % (SHARED, name), days * 86400)
        self.write(SHARED + "/.backup/a-file", "x")
        self.age(SHARED + "/.backup/a-file", 400 * 86400)
        self.sync("auto")
        self.assertFalse(os.path.exists(self.worlds[1].path(SHARED + "/.backup/20250101-000000")))
        self.assertTrue(os.path.exists(self.worlds[1].path(SHARED + "/.backup/20260101-000000")))

    def test_log_keeps_its_last_500_lines(self):
        self.sync("auto")
        log = self.machine_file("sync.log")
        self.write(log, "".join("line %d\n" % i for i in range(510)))
        self.sync("auto")
        lines = self.read(log).splitlines()
        self.assertEqual((len(lines), lines[0]), (500, "line 11"))

    def test_status_lists_machines_in_the_same_order(self):
        for name, text in (("pc", '{"ok": true}'), ("pc-2", '{"ok": false, "error": "x"}'), ("PC", "[1]"),
                           ("laptop", "{nope"), ("pc_3", "{}"), (".hidden", "{}")):
            self.write("%s/machines/%s/last-run.json" % (SHARED, name), text)
        self.write(SHARED + "/machines/empty/sync.log", "x")
        code, out = self.sync("status")
        self.assertNotIn(".hidden", out)
        self.assertNotIn("empty", out)


class CommandLineParity(ParityCase):
    def test_folder_from_the_environment(self):
        self.local("alpha")
        self.mkdir("home/OneDrive")
        self.assertIn("OneDrive", self.sync("plan", dir=False)[1]["sync_dir"])
        self.mkdir("else/Work OneDrive")
        env = {"OneDrive": "{ROOT}/else/Work OneDrive"}
        self.assertIn("Work OneDrive", self.sync("plan", dir=False, env=env)[1]["sync_dir"])
        env = {"OneDrive": "{ROOT}/else/gone"}
        self.sync("plan", dir=False, env=env)
        env["CLAUDE_SYNC_DIR"] = "{ROOT}/else/custom/dir"
        self.assertIn("custom", self.sync("plan", dir=False, env=env)[1]["sync_dir"])

    def test_mac_cloud_storage_folder(self):
        self.mkdir("home/Library/CloudStorage/OneDrive-Personal")
        self.mkdir("home/Library/CloudStorage/OneDrive-Business")
        self.mkdir("home/Library/CloudStorage/GoogleDrive-me")
        self.assertIn("OneDrive-Business", self.sync("plan", dir=False)[1]["sync_dir"])

    def test_no_folder_anywhere(self):
        for command in ("plan", "apply", "manifest", "auto", "status", "schedule"):
            self.assertEqual(self.sync(command, dir=False)[0], 1)

    def test_folder_is_made_absolute(self):
        self.local("alpha")
        self.sync("apply", "--push", "all", "--dir", "share/./x/../ClaudeSync/", dir=False)
        self.assertEqual(self.sync("plan")[1]["skills"]["identical"], 1)
        self.sync("plan", "--dir", "../ClaudeSync", dir=False, cwd="share/ClaudeSync")
        self.sync("plan", "--dir", "", dir=False, env={"CLAUDE_SYNC_DIR": "{ROOT}/" + SHARED})

    def test_wrong_command_lines(self):
        for args in (["frobnicate"], [], ["plan", "--nope"], ["schedule", "sometimes"],
                     ["schedule", "install", "--every", "half"]):
            self.assertEqual(self.sync(*args)[0], 2, args)

    def test_schedule_refuses_before_touching_anything(self):
        self.assertEqual(self.sync("schedule")[0], 1)
        self.assertEqual(self.sync("schedule", "install", "--every", "0")[0], 1)
        self.assertEqual(self.sync("schedule", "install", "--every", "-3")[0], 1)

    def test_flags_are_taken_in_any_order_and_form(self):
        self.local("alpha")
        self.local("beta")
        self.sync("--push=alpha", "apply")
        self.sync("apply", "--push", "nope", "--push", "beta")
        self.sync("plan", "--pull", "ignored", "--every", "9")


class RandomHistories(ParityCase):
    """Random edits on both sides, with a run of the tool after each few."""

    SKILL_NAMES = ["alpha", "beta", "gamma", "Delta skill", "\u00fcn\u00ef"]
    FILES = ["SKILL.md", "a.md", "b.py", "Zed.txt", "\u00e9t\u00e9.md", "sp ace.txt", "lib/x.py", "lib/sub/y.py",
             "ref/z.md", "lib/.git/HEAD", ".git/config", "node_modules/m/i.js", "lib/c.pyc", ".venv/cfg",
             "__pycache__/d.pyc", "deep/er/est/f.md"]

    def play(self, seed):
        rng = random.Random(seed)
        self.write("else/common/a.py", "a\n")
        self.write("else/common/sub/b.py", "b\n")
        self.write("else/notes.md", "notes\n")
        self.as_json("home/.claude.json", {"mcpServers": {"gh": {"command": "{ROOT}/home/bin/gh", "env": {"T": "s"}}}})
        if rng.random() < 0.5:
            self.uv(rng.sample(["ruff", "black", "mypy"], rng.randint(0, 3)))

        def edit(side):
            skill = "%s/%s" % (side, rng.choice(self.SKILL_NAMES))
            exists = os.path.isdir(self.worlds[0].path(skill))
            roll = rng.random()
            if not exists or roll < 0.08:
                files = ["SKILL.md"] + rng.sample(self.FILES[1:], rng.randint(0, 6))
                for f in files:
                    self.try_write("%s/%s" % (skill, f), "%s %d\n" % (f, rng.randint(0, 3)))
            elif roll < 0.5:
                self.try_write("%s/%s" % (skill, rng.choice(self.FILES)), "edit %d\n" % rng.randint(0, 9))
            elif roll < 0.7:
                self.remove("%s/%s" % (skill, rng.choice(self.FILES)))
            elif roll < 0.78:
                self.remove("%s/%s" % (skill, rng.choice(["lib", "ref", "deep", "lib/sub"])))
            elif roll < 0.84:
                self.remove(skill)
            elif roll < 0.96 and CAN_LINK and side == SKILLS:
                name, target = rng.choice([("lib", "else/common"), ("notes.md", "else/notes.md"),
                                           ("gone", "else/missing"), ("ref", "else/common/sub"),
                                           ("loop", skill), ("a.md", "else/notes.md")])
                path = "%s/%s" % (skill, name)
                if not os.path.lexists(self.worlds[0].path(path)):
                    self.link(target, path)
            else:
                self.try_write("%s/%s" % (skill, rng.choice(["lib", "ref", "deep"])), "a file now\n")

        for _ in range(rng.randint(8, 14)):
            for _ in range(rng.randint(1, 4)):
                edit(rng.choice([SKILLS, SKILLS, REMOTE]))
            roll = rng.random()
            if roll < 0.2:
                self.sync("plan")
            elif roll < 0.6:
                self.sync("apply", "--push", "all", "--pull", "all")
            elif roll < 0.72:
                side = rng.choice(["--push", "--pull"])
                self.sync("apply", side, rng.choice(self.SKILL_NAMES))
            elif roll < 0.92:
                self.sync("auto")
            else:
                self.sync("manifest", "--plugins", rng.choice(["legal", "a,b", ""]))
        self.sync("plan")
        self.sync("status")

    def try_write(self, rel, text):
        """Write a file unless a file or a link is where one of its folders would go."""
        path = self.worlds[0].path(rel)
        folder = os.path.dirname(path)
        while not os.path.lexists(folder):
            folder = os.path.dirname(folder)
        if os.path.isdir(folder) and not os.path.islink(folder) and not os.path.isdir(path) \
                and not os.path.islink(path):
            self.write(rel, text)

    def test_random_histories(self):
        for seed in range(SEEDS):
            with self.subTest(seed=seed):
                self.setUp()
                try:
                    self.play(seed)
                finally:
                    self.doCleanups()


if __name__ == "__main__":
    unittest.main()
