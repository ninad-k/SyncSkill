"""The text the scheduler hands to the system, pinned in files.

tests/golden holds what scheduler.py builds for a few fixed inputs: the PowerShell
scripts, the launchd plist and the crontab lines. This test checks scheduler.py
against those files, and the Rust version checks itself against the same files
(`cargo test`), so the two cannot drift apart on any system.

After a deliberate change to scheduler.py, rewrite the files and review the diff:

    UPDATE_GOLDEN=1 python -m unittest discover -s tests -p "test_golden.py"
"""
import base64
import json
import os
import unittest
from unittest import mock

from _load import load_scheduler, no_subprocess

GOLDEN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "golden")
UPDATE = bool(os.environ.get("UPDATE_GOLDEN"))


class As:
    """Stands in for `os` inside scheduler.py and reports another system."""

    def __init__(self, real, **overrides):
        self._real = real
        self.__dict__.update(overrides)

    def __getattr__(self, name):
        return getattr(self._real, name)


class GoldenTests(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        self.s = load_scheduler()
        no_subprocess(self)
        with open(os.path.join(GOLDEN, "cases.json"), encoding="utf-8") as fh:
            self.cases = json.load(fh)

    def check(self, name, text):
        path = os.path.join(GOLDEN, name)
        if UPDATE:
            with open(path, "w", encoding="utf-8", newline="\n") as fh:
                fh.write(text)
        with open(path, encoding="utf-8", newline="") as fh:
            self.assertEqual(text, fh.read().replace("\r\n", "\n"), name)  # git may check out CRLF

    def test_windows_task(self):
        for case in self.cases["windows"]:
            self.check(case["file"], self.s.windows_script(case["args"], case["hours"]))

    def test_windows_remove_and_show(self):
        sent = []
        with mock.patch.object(self.s, "os", As(os, name="nt")), \
                mock.patch.object(self.s, "_powershell", side_effect=lambda script: sent.append(script) or "none"):
            self.s.remove()
            self.s.show()
        self.check(self.cases["windows_remove"], sent[0])
        self.check(self.cases["windows_show"], sent[1])

    def test_launchd_agent(self):
        for case in self.cases["launchd"]:
            self.check(case["file"], self.s.launchd_plist(case["args"], case["hours"]).decode("utf-8"))

    def test_crontab_lines(self):
        for case in self.cases["cron"]:
            self.check(case["file"], "\n".join(self.s.cron_lines(case["args"], case["hours"])) + "\n")

    def test_encoded_command(self):
        """What _powershell passes to -EncodedCommand: base64 of UTF-16, low byte first."""
        for case in self.cases["encoded"]:
            encoded = base64.b64encode(case["script"].encode("utf-16-le")).decode("ascii")
            if UPDATE:
                case["base64"] = encoded
            self.assertEqual(encoded, case["base64"], case["script"])
        if UPDATE:
            with open(os.path.join(GOLDEN, "cases.json"), "w", encoding="utf-8", newline="\n") as fh:
                json.dump(self.cases, fh, indent=2)
                fh.write("\n")


if __name__ == "__main__":
    unittest.main()
