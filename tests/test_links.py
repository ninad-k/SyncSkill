"""Links in and around skills: read through, never written through."""
import os
import shutil
import unittest

from _load import SyncTestCase

FILES = {"SKILL.md": "s\n", "lib/a.py": "a\n", "lib/sub/b.py": "b\n"}


class LinkHashTests(SyncTestCase):
    def test_linked_folder_hashes_like_a_real_one(self):
        real = self.local_skill("real", FILES)
        linked = self.local_skill("linked", {"SKILL.md": "s\n"})
        self.link(os.path.join(real, "lib"), os.path.join(linked, "lib"))
        self.assertEqual(self.sync.digest(linked)[0], self.sync.digest(real)[0])

    def test_linked_file_hashes_like_a_real_one(self):
        real = self.local_skill("real", FILES)
        linked = self.local_skill("linked", {"lib/a.py": "a\n", "lib/sub/b.py": "b\n"})
        self.link(os.path.join(real, "SKILL.md"), os.path.join(linked, "SKILL.md"))
        self.assertEqual(self.sync.digest(linked)[0], self.sync.digest(real)[0])

    def test_broken_link_is_skipped(self):
        one, two = self.local_skill("one", FILES), self.local_skill("two", FILES)
        self.link(os.path.join(self.tmp, "missing"), os.path.join(two, "gone"))
        self.link(os.path.join(self.tmp, "missing"), os.path.join(two, "lib", "gone.py"))
        self.assertEqual(self.sync.digest(two)[0], self.sync.digest(one)[0])

    def test_link_back_to_a_parent_folder_is_skipped(self):
        one, two = self.local_skill("one", FILES), self.local_skill("two", FILES)
        self.link(two, os.path.join(two, "lib", "up"))
        self.link(os.path.join(two, "lib"), os.path.join(two, "lib", "sub", "round"))
        self.assertEqual(self.sync.digest(two)[0], self.sync.digest(one)[0])


class LinkedFolderTests(SyncTestCase):
    """A skill that links to a folder kept somewhere else on this machine."""

    def setUp(self):
        super().setUp()
        self.common = os.path.join(self.tmp, "common")
        self.write(os.path.join(self.common, "a.py"), "a v1\n")
        self.write(os.path.join(self.common, "sub", "b.py"), "b v1\n")
        self.write(os.path.join(self.common, ".git", "HEAD"), "ref")
        self.src = self.local_skill("alpha", {"SKILL.md": "v1\n"})
        self.lib = self.link(self.common, os.path.join(self.src, "lib"))
        self.sync_all()
        self.rlib = os.path.join(self.remote, "alpha", "lib")

    def test_push_copies_what_the_link_points_to(self):
        self.assertFalse(os.path.islink(self.rlib))
        self.assertEqual(self.read(os.path.join(self.rlib, "sub", "b.py")), "b v1\n")
        self.assertEqual(sorted(os.listdir(self.rlib)), ["a.py", "sub"])

    def test_nothing_to_do_after_the_first_sync(self):
        """The hash used to skip a linked folder that the copy included, so this planned a pull."""
        self.assertClean(self.plan())
        self.assertTrue(os.path.islink(self.lib))

    def test_edit_in_the_linked_folder_is_pushed(self):
        self.write(os.path.join(self.common, "a.py"), "a v2 local\n")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])
        self.assertEqual(self.read(os.path.join(self.rlib, "a.py")), "a v2 local\n")

    def test_pull_of_another_file_keeps_the_link(self):
        self.write(os.path.join(self.remote, "alpha", "SKILL.md"), "v2 remote\n")
        done = self.sync_all()
        self.assertEqual(done["pulled"], ["alpha"])
        self.assertNotIn("unlinked", done)
        self.assertEqual(self.read(os.path.join(self.src, "SKILL.md")), "v2 remote\n")
        self.assertTrue(os.path.islink(self.lib))
        self.assertClean(self.plan())

    def test_pull_never_writes_through_the_link(self):
        self.write(os.path.join(self.rlib, "a.py"), "a v2 remote\n")
        os.remove(os.path.join(self.rlib, "sub", "b.py"))
        done = self.sync_all()
        self.assertEqual((done["pulled"], done["unlinked"]), (["alpha"], ["alpha/lib"]))
        # the folder the link pointed to is as it was
        self.assertEqual(self.read(os.path.join(self.common, "a.py")), "a v1\n")
        self.assertEqual(self.read(os.path.join(self.common, "sub", "b.py")), "b v1\n")
        self.assertEqual(self.read(os.path.join(self.common, ".git", "HEAD")), "ref")
        # and the skill holds a real folder with the new content
        self.assertFalse(os.path.islink(self.lib))
        self.assertEqual(self.read(os.path.join(self.lib, "a.py")), "a v2 remote\n")
        self.assertFalse(os.path.exists(os.path.join(self.lib, "sub", "b.py")))
        self.assertClean(self.plan())

    def test_unattended_run_records_the_replaced_link(self):
        self.write(os.path.join(self.rlib, "a.py"), "a v2 remote\n")
        self.age(os.path.join(self.remote, "alpha"), 3600)
        st = self.sync.auto(self.sync_dir)
        self.assertEqual((st["pulled"], st["unlinked"]), (["alpha"], ["alpha/lib"]))
        self.assertEqual(self.read(os.path.join(self.common, "a.py")), "a v1\n")
        self.assertNotIn("unlinked", self.sync.auto(self.sync_dir))

    def test_backup_holds_what_the_link_pointed_to(self):
        self.write(os.path.join(self.rlib, "a.py"), "a v2 remote\n")
        backup = self.sync_all()["backup"]
        self.assertEqual(self.read(os.path.join(backup, "local", "alpha", "lib", "a.py")), "a v1\n")

    def test_link_gone_from_the_source_is_removed_and_its_target_kept(self):
        shutil.rmtree(self.rlib)
        self.assertEqual(self.sync_all()["unlinked"], ["alpha/lib"])
        self.assertFalse(os.path.lexists(self.lib))
        self.assertEqual(self.read(os.path.join(self.common, "a.py")), "a v1\n")
        self.assertEqual(self.read(os.path.join(self.common, "sub", "b.py")), "b v1\n")
        self.assertClean(self.plan())

    def test_link_replaced_by_a_file_in_the_source(self):
        shutil.rmtree(self.rlib)
        self.write(self.rlib, "a file now\n")
        self.sync_all()
        self.assertFalse(os.path.islink(self.lib))
        self.assertEqual(self.read(self.lib), "a file now\n")
        self.assertEqual(self.read(os.path.join(self.common, "a.py")), "a v1\n")


class LinkedFileTests(SyncTestCase):
    def setUp(self):
        super().setUp()
        self.target = self.write(os.path.join(self.tmp, "notes", "shared.md"), "notes v1\n")
        self.src = self.local_skill("alpha", {"SKILL.md": "v1\n"})
        self.notes = self.link(self.target, os.path.join(self.src, "notes.md"))
        self.sync_all()
        self.rnotes = os.path.join(self.remote, "alpha", "notes.md")

    def test_push_copies_the_file_and_plans_nothing(self):
        self.assertFalse(os.path.islink(self.rnotes))
        self.assertEqual(self.read(self.rnotes), "notes v1\n")
        self.assertClean(self.plan())

    def test_pull_of_another_file_keeps_the_link(self):
        self.write(os.path.join(self.remote, "alpha", "SKILL.md"), "v2 remote\n")
        self.sync_all()
        self.assertTrue(os.path.islink(self.notes))
        self.assertClean(self.plan())

    def test_pull_never_writes_through_the_link(self):
        self.write(self.rnotes, "notes v2 remote\n")
        self.assertEqual(self.sync_all()["unlinked"], ["alpha/notes.md"])
        self.assertEqual(self.read(self.target), "notes v1\n")
        self.assertFalse(os.path.islink(self.notes))
        self.assertEqual(self.read(self.notes), "notes v2 remote\n")
        self.assertClean(self.plan())

    def test_link_gone_from_the_source_is_removed_and_its_target_kept(self):
        os.remove(self.rnotes)
        self.assertEqual(self.sync_all()["unlinked"], ["alpha/notes.md"])
        self.assertFalse(os.path.lexists(self.notes))
        self.assertEqual(self.read(self.target), "notes v1\n")


class BrokenLinkTests(SyncTestCase):
    def setUp(self):
        super().setUp()
        self.src = self.local_skill("alpha", {"SKILL.md": "v1\n"})
        self.gone = self.link(os.path.join(self.tmp, "missing"), os.path.join(self.src, "gone"))

    def test_it_does_not_stop_the_plan(self):
        """One broken link used to make plan fail for every skill."""
        self.local_skill("beta")
        self.assertEqual(self.plan()["skills"]["push"], ["alpha", "beta"])

    def test_it_is_not_copied_and_stays_where_it_is(self):
        self.sync_all()
        self.assertEqual(os.listdir(os.path.join(self.remote, "alpha")), ["SKILL.md"])
        self.assertClean(self.plan())
        self.write(os.path.join(self.remote, "alpha", "SKILL.md"), "v2 remote\n")
        self.sync_all()
        self.assertTrue(os.path.islink(self.gone))

    def test_it_gives_way_to_a_synced_file_of_the_same_name(self):
        self.sync_all()
        self.write(os.path.join(self.remote, "alpha", "gone"), "a real file\n")
        self.assertEqual(self.sync_all()["unlinked"], ["alpha/gone"])
        self.assertFalse(os.path.islink(self.gone))
        self.assertEqual(self.read(self.gone), "a real file\n")

    def test_it_gives_way_to_a_synced_folder_of_the_same_name(self):
        self.sync_all()
        self.write(os.path.join(self.remote, "alpha", "gone", "x.md"), "x\n")
        self.sync_all()
        self.assertEqual(self.read(os.path.join(self.gone, "x.md")), "x\n")
        self.assertClean(self.plan())

    def test_it_gives_way_to_a_pulled_skill(self):
        self.remote_skill("beta", {"SKILL.md": "b\n"})
        beta = self.link(os.path.join(self.tmp, "missing"), os.path.join(self.skills, "beta"))
        self.assertEqual(self.apply(pull="beta")["unlinked"], ["beta"])
        self.assertFalse(os.path.islink(beta))
        self.assertEqual(self.read(os.path.join(beta, "SKILL.md")), "b\n")


class LinkLoopTests(SyncTestCase):
    def test_link_back_to_a_parent_folder_is_not_followed(self):
        src = self.local_skill("alpha", {"SKILL.md": "s\n", "ref/a.md": "a"})
        up = self.link(src, os.path.join(src, "ref", "up"))
        self.sync_all()
        self.assertEqual(os.listdir(os.path.join(self.remote, "alpha", "ref")), ["a.md"])
        self.assertClean(self.plan())
        self.write(os.path.join(self.remote, "alpha", "ref", "a.md"), "a2")
        self.sync_all()
        self.assertTrue(os.path.islink(up))
        self.assertClean(self.plan())


class LinkedSkillFolderTests(SyncTestCase):
    """~/.claude/skills/alpha is itself a link, for example into a repository checkout."""

    def setUp(self):
        super().setUp()
        self.real = self.make_skill(os.path.join(self.tmp, "code"), "alpha",
                                    {"SKILL.md": "v1\n", "ref/a.md": "a\n", ".git/HEAD": "ref"})
        self.linked = self.link(self.real, os.path.join(self.skills, "alpha"))
        self.sync_all()

    def test_it_is_pushed_like_any_skill(self):
        self.assertEqual(self.read(os.path.join(self.remote, "alpha", "ref", "a.md")), "a\n")
        self.assertFalse(os.path.exists(os.path.join(self.remote, "alpha", ".git")))
        self.assertClean(self.plan())

    def test_pull_goes_into_the_folder_behind_the_link(self):
        """A pull used to stop with an error here, so the skill never got an update."""
        self.write(os.path.join(self.remote, "alpha", "SKILL.md"), "v2 remote\n")
        os.remove(os.path.join(self.remote, "alpha", "ref", "a.md"))
        done = self.sync_all()
        self.assertEqual(done["pulled"], ["alpha"])
        self.assertTrue(os.path.islink(self.linked))
        self.assertEqual(self.read(os.path.join(self.real, "SKILL.md")), "v2 remote\n")
        self.assertFalse(os.path.exists(os.path.join(self.real, "ref", "a.md")))
        self.assertEqual(self.read(os.path.join(self.real, ".git", "HEAD")), "ref")
        self.assertEqual(self.read(os.path.join(done["backup"], "local", "alpha", "ref", "a.md")), "a\n")
        self.assertClean(self.plan())


class LinkIntoTheSharedCopyTests(SyncTestCase):
    """A link in the local skill that leads into the shared copy of the same
    skill, so the two sides are one folder or one file there."""

    def setUp(self):
        super().setUp()
        self.local_skill("alpha", {"SKILL.md": "v1\n"})
        self.shared = self.remote_skill(
            "alpha", {"SKILL.md": "v1\n", "lib/a.py": "a\n", "notes.md": "notes\n"})
        self.lib = self.link(os.path.join(self.shared, "lib"),
                             os.path.join(self.skills, "alpha", "lib"))
        self.notes = self.link(os.path.join(self.shared, "notes.md"),
                               os.path.join(self.skills, "alpha", "notes.md"))
        self.sync_all()

    def assertSharedFilesIntact(self):
        self.assertEqual(self.read(os.path.join(self.shared, "lib", "a.py")), "a\n")
        self.assertEqual(self.read(os.path.join(self.shared, "notes.md")), "notes\n")
        self.assertTrue(os.path.islink(self.lib))
        self.assertTrue(os.path.islink(self.notes))

    def test_nothing_to_do(self):
        self.assertClean(self.plan())

    def test_push_leaves_the_shared_files_alone(self):
        """The copy used to remove each shared file and then find nothing to copy."""
        self.write(os.path.join(self.skills, "alpha", "SKILL.md"), "v2\n")
        self.assertEqual(self.sync_all()["pushed"], ["alpha"])
        self.assertEqual(self.read(os.path.join(self.shared, "SKILL.md")), "v2\n")
        self.assertSharedFilesIntact()
        self.assertClean(self.plan())

    def test_pull_keeps_the_links(self):
        self.write(os.path.join(self.shared, "SKILL.md"), "v2 remote\n")
        done = self.sync_all()
        self.assertEqual(done["pulled"], ["alpha"])
        self.assertNotIn("unlinked", done)
        self.assertSharedFilesIntact()
        self.assertClean(self.plan())

    def test_skill_folder_linked_to_its_shared_copy(self):
        shared = self.remote_skill("beta", {"SKILL.md": "b\n", "x/y.md": "y\n"})
        self.link(shared, os.path.join(self.skills, "beta"))
        self.assertClean(self.plan())
        for side in ("push", "pull"):
            self.apply(**{side: "beta"})
            self.assertEqual(self.read(os.path.join(shared, "x", "y.md")), "y\n")
            self.assertEqual(self.read(os.path.join(shared, "SKILL.md")), "b\n")


@unittest.skipUnless(os.name == "nt", "junctions exist only on Windows")
class JunctionTests(SyncTestCase):
    """A junction is the usual way to link a folder on Windows."""

    def setUp(self):
        super().setUp()
        import _winapi
        self.common = os.path.join(self.tmp, "common")
        self.write(os.path.join(self.common, "a.py"), "a v1\n")
        self.src = self.local_skill("alpha", {"SKILL.md": "v1\n"})
        self.lib = os.path.join(self.src, "lib")
        _winapi.CreateJunction(self.common, self.lib)
        self.sync_all()
        self.rlib = os.path.join(self.remote, "alpha", "lib")

    def test_it_counts_as_a_link(self):
        self.assertTrue(self.sync.is_link(self.lib))
        self.assertFalse(self.sync.is_link(self.common))

    def test_it_is_read_through_and_plans_nothing(self):
        self.assertEqual(self.read(os.path.join(self.rlib, "a.py")), "a v1\n")
        self.assertClean(self.plan())
        self.assertTrue(self.sync.is_link(self.lib))

    def test_pull_never_writes_through_it(self):
        self.write(os.path.join(self.rlib, "a.py"), "a v2 remote\n")
        self.sync_all()
        self.assertEqual(self.read(os.path.join(self.common, "a.py")), "a v1\n")
        self.assertFalse(self.sync.is_link(self.lib))
        self.assertEqual(self.read(os.path.join(self.lib, "a.py")), "a v2 remote\n")
        self.assertClean(self.plan())

    def test_gone_from_the_source_it_is_removed_and_its_target_kept(self):
        shutil.rmtree(self.rlib)
        self.sync_all()
        self.assertFalse(os.path.lexists(self.lib))
        self.assertEqual(self.read(os.path.join(self.common, "a.py")), "a v1\n")


if __name__ == "__main__":
    unittest.main()
