# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""oos-mount-data repairs by itself only the leftovers of a cut that e2fsck -p refuses (an unattached inode, with the
bitmap and free-count differences of the same cut) and leaves anything else unmounted, as before. Scripted: the read-only
check's output as e2fsprogs 1.47 prints it, one line changed at a time, on any host. With e2fsprogs: a 16 MiB ext2 file
in place of the data area, the leftovers made with debugfs as a cut left them on a DHO924S, then repaired, mounted and
every file kept; and the same with damage beside them, refused. No card, no scope."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import test_data_first_format as first
import test_data_journal as journal

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "rootfs/initramfs/bin/oos-mount-data"
REPAIRED = "oos-mount-data: repaired after a cut"

# e2fsck -fn on the area the cut left (reproduced with debugfs; the unit's had inode 2076, block 9731, inode 2079)
LEFTOVERS = """e2fsck 1.47.2 (1-Jan-2025)
Pass 1: Checking inodes, blocks, and sizes
Pass 2: Checking directory structure
Pass 3: Checking directory connectivity
Pass 4: Checking reference counts
Unattached inode 14
Connect to /lost+found? no

Pass 5: Checking group summary information
Block bitmap differences:  +599
Fix? no

Free blocks count wrong for group #0 (7589, counted=7590).
Fix? no

Free blocks count wrong (15201, counted=15202).
Fix? no

Inode bitmap differences:  +15
Fix? no

Free inodes count wrong for group #0 (2033, counted=2034).
Fix? no

Free inodes count wrong (4081, counted=4082).
Fix? no


oosdata: ********** WARNING: Filesystem still has errors **********

oosdata: 15/4096 files (0.0% non-contiguous), 1183/16384 blocks
"""
REPAIR = """e2fsck 1.47.2 (1-Jan-2025)
Unattached inode 14
Connect to /lost+found? yes

oosdata: ***** FILE SYSTEM WAS MODIFIED *****
"""


def changed(old, new):
    assert LEFTOVERS.count(old) == 1, old
    return LEFTOVERS.replace(old, new)


# the leftovers, as e2fsck prints other states of the same kind
ACCEPTED = {
    "as on the unit": LEFTOVERS,
    "an empty file": changed("Unattached inode 14\n", "Unattached zero-length inode 14.  Clear? no\n\n"
                                                      "Unattached inode 14\n"),
    "ranges both ways": changed("+599\n", "+(600--619) -(5000--5002)\n"),
    "a bitmap difference only": changed("Unattached inode 14\nConnect to /lost+found? no\n", ""),
}
# one line more or changed: all but the last are kinds of damage the repair must not touch
REFUSED = {
    "a link count": changed("Pass 5", "Inode 13 ref count is 2, should be 1.  Fix? no\n\nPass 5"),
    "shared blocks": changed("Pass 2", "\nRunning additional passes to resolve blocks claimed by more than one inode..."
                                       "\nPass 1B: Rescanning for multiply-claimed blocks\nPass 2"),
    "a directory": changed("Pass 4", "Unconnected directory inode 16 (was in /)\nConnect to /lost+found? no\n\nPass 4"),
    "an entry": changed("Pass 3", "Entry 'a.png' in /shots (13) has deleted/unused inode 17.  Clear? no\n\nPass 3"),
    "a directory count": changed("\n\noosdata: *", "Directories count wrong for group #0 (5, counted=4).\nFix? no\n"
                                                   "\n\noosdata: *"),
    "the superblock": changed("Pass 1:", "Superblock has an invalid journal (inode 8).\nClear? no\n\nPass 1:"),
    "a question answered": changed("Connect to /lost+found? no", "Connect to /lost+found? yes"),
    "a question missing": changed("Fix? no\n\nInode bitmap", "\nInode bitmap"),
    "another question": changed("Connect to /lost+found? no", "Clear? no"),
    "a line longer": changed("+599\n", "+599 x\n"),
    "nothing found": "e2fsck 1.47.2 (1-Jan-2025)\n",
}


class Scripted(unittest.TestCase):
    """e2fsck answers each call in turn from out.N and rc.N: -fp, -fn, -fy, -fn."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = root = Path(directory.name)
        for sub in ("bin", "tmp", "sys-block", "oos/setups"):
            (root / sub).mkdir(parents=True)
        fakes = {name: first.FAKES[name] for name in ("date", "wc", "mount", "mkdir", "df")}
        fakes["e2fsck"] = ('#!/bin/sh\necho "check $*" >> trace\nn=$(($(cat n 2>/dev/null || echo 0) + 1))\n'
                           'echo $n > n\n[ -f out.$n ] && cat out.$n\nexit $(cat rc.$n 2>/dev/null || echo 0)')
        fakes["oos-conf"] = "#!/bin/sh\nexit 0"
        for name, body in fakes.items():
            (root / "bin" / name).write_text(body + "\n")
            (root / "bin" / name).chmod(0o700)
        for name, text in {"mounts": "", "sys-block/start": "123456\n", "sys-block/size": "32768\n",
                           "board": "OOS_OOSDATA_LBA=123456\nOOS_OOSDATA_SECTORS=32768\n"}.items():
            (root / name).write_text(text)
        # an ext2 superblock without a journal; the rest of the card is never read
        (root / "card").write_bytes(bytes(1080) + b"\x53\xef" + bytes(966))
        (root / "script").write_text(journal.Journal.harnessed(self, SCRIPT.read_text()))

    def run_mount(self, *answers):
        """ANSWERS: (status, output) of each e2fsck call after -fp, which returns 4."""
        for n, (rc, out) in enumerate(((4, ""), *answers), 1):
            (self.root / f"rc.{n}").write_text(f"{rc}\n")
            (self.root / f"out.{n}").write_text(out)
        env = dict(os.environ, PATH=f"{self.root / 'bin'}:{os.environ['PATH']}", OOS_BOARD_FILE="./board",
                   HOST_PATH=os.environ["PATH"],
                   TMPDIR=str(self.root / "tmp"), LC_ALL="C")
        result = subprocess.run(["sh", "script"], cwd=self.root, env=env, capture_output=True, text=True,
                                timeout=60)
        return result, (self.root / "trace").read_text().splitlines()

    # Break it catches: a pattern that misses a form e2fsck prints for the same leftovers (the area stays unmounted
    # again), a repair without its read-back check, no trace of the repair on /oos
    def test_the_leftovers_are_repaired_checked_and_mounted(self):
        for case, output in ACCEPTED.items():
            with self.subTest(case=case):
                report = self.root / "oos/oos-data-repair.log"
                report.unlink(missing_ok=True)
                (self.root / "n").unlink(missing_ok=True)
                (self.root / "trace").write_text("")
                result, calls = self.run_mount((4, output), (1, REPAIR), (0, ""))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(calls, ["check -fp card", "check -fn card", "check -fy card", "check -fn card",
                                         "mount"], result.stdout)
                self.assertIn(REPAIRED, result.stdout)
                self.assertEqual(report.read_text(), f"== {first.NOW}\n{output}{REPAIR}")

    # Break it catches: a repair of anything beyond the leftovers of a cut (one strange line is enough to refuse),
    # and a read-only check whose status is not the one for errors left
    def test_anything_else_stays_unmounted_without_a_repair(self):
        cases = {name: (4, output) for name, output in REFUSED.items()}
        cases.update({f"status {rc}": (rc, LEFTOVERS) for rc in (0, 1, 8, 12, 127)})
        for case, answer in cases.items():
            with self.subTest(case=case):
                (self.root / "n").unlink(missing_ok=True)
                (self.root / "trace").write_text("")
                result, calls = self.run_mount(answer)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertEqual(calls, ["check -fp card", "check -fn card"], result.stdout)
                self.assertIn(f"e2fsck -fn {answer[0]}, not only for the leftovers of a cut, leaving card unmounted",
                              result.stdout)
                self.assertFalse((self.root / "oos/oos-data-repair.log").exists())

    # Break it catches: a mount after a repair that failed or that the read-only check does not find clean
    def test_a_repair_that_does_not_end_clean_stays_unmounted(self):
        for fy, verify in ((4, 0), (8, 0), (2, 0), (1, 4), (0, 4), (1, 8)):
            with self.subTest(fy=fy, verify=verify):
                (self.root / "n").unlink(missing_ok=True)
                (self.root / "trace").write_text("")
                result, calls = self.run_mount((4, LEFTOVERS), (fy, REPAIR), (verify, ""))
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                checks = ["check -fp card", "check -fn card", "check -fy card"] + ["check -fn card"] * (fy < 2)
                self.assertEqual(calls, checks, result.stdout)
                self.assertIn(f"the repair did not end clean (e2fsck returned {verify or fy})", result.stdout)
                self.assertIn(LEFTOVERS, result.stdout)
                self.assertIn(REPAIR, result.stdout)



@unittest.skipUnless(journal.E2FSPROGS, "no e2fsprogs (e2fsck, mke2fs, tune2fs, debugfs): the repair is not tested")
class WithE2fsprogs(unittest.TestCase):
    setUp = journal.Journal.setUp
    tool = journal.Journal.tool
    ext2 = journal.Journal.ext2
    run_mount = journal.Journal.run_mount
    card = journal.Journal.card
    assert_clean = journal.Journal.assert_clean
    assert_whole = journal.Journal.assert_whole
    harnessed = journal.Journal.harnessed
    made = {}

    def debugfs(self, *commands):
        (self.root / "commands").write_text("\n".join(commands) + "\n")
        self.tool("debugfs", "-w", "-f", "commands", image=self.root / "card")

    def inode(self, name):
        stat = self.tool("debugfs", "-R", f"stat {name}", image=self.root / "card").stdout.decode()
        return int(stat.split("Inode: ", 1)[1].split()[0])

    def leftovers(self, *options):
        """The area with FILES and what the cut on the unit left: a 589-byte file whose directory entry was not
        written, and a block and an inode of another file that its bitmaps do not mark. Returns the lost file."""
        self.ext2(self.root / "card", *options)
        lost = journal.blob("lost", 589)
        (self.root / "files/lost").write_bytes(lost)
        self.debugfs("write files/lost setups/two.setup")
        lost_inode = self.inode("setups/two.setup")
        block = self.tool("debugfs", "-R", "blocks cal/ch1.cal", image=self.root / "card").stdout.split()[0].decode()
        self.debugfs("unlink setups/two.setup", f"freeb {block}", "freei cal/ch1.cal")
        return lost_inode, lost

    # The state seen on a DHO924S after a mains cut in the stop after an install: repaired without a person, every
    # file as it was, the lost one in lost+found, the checks on /oos; the next start finds the area clean
    def test_the_leftovers_of_a_cut_are_repaired_and_every_file_kept(self):
        for options in ((), ("-O", "has_journal", "-J", "size=1")):
            with self.subTest(journal=bool(options)):
                (self.root / "oos/oos-data-repair.log").unlink(missing_ok=True)
                inode, lost = self.leftovers(*options)
                result, calls = self.run_mount()
                self.assert_whole(result, journal=bool(options))
                self.assertEqual([c for c in calls if not c.startswith("check")], ["mount"], result.stdout)
                self.assertIn(REPAIRED, result.stdout)
                found = self.tool("debugfs", "-R", f"cat lost+found/#{inode}", image=self.root / "card").stdout
                self.assertEqual(found, lost)
                report = (self.root / "oos/oos-data-repair.log").read_text()
                self.assertIn(f"Unattached inode {inode}\nConnect to /lost+found? no", report)
                self.assertIn(f"Unattached inode {inode}\nConnect to /lost+found? yes", report)
                result, calls = self.run_mount()
                self.assert_whole(result, journal=bool(options))
                self.assertNotIn(REPAIRED, result.stdout)
                self.assertEqual(calls, ["check -fp card", "mount"])
                self.assertEqual((self.root / "oos/oos-data-repair.log").read_text(), report)

    # Break it catches: damage beside the leftovers repaired along with them (e2fsck -y would): the area stays as
    # e2fsck -p left it, unmounted, for a person. What e2fsck -p repairs itself before it stops at the unattached inode
    # (an entry of a deleted inode, a link count) it repaired before this change as well.
    def test_damage_beside_the_leftovers_is_left_unmounted(self):
        def block():
            return self.tool("debugfs", "-R", "blocks cal/ch1.cal", image=self.root / "card").stdout.split()[0].decode()

        cases = {"a lost directory": lambda: ["mkdir lostdir", "unlink lostdir"],
                 "a block outside the area": lambda: ["sif shots/a.png block[2] 99999"],
                 "shared blocks": lambda: [f"sif setups/one.setup block[0] {block()}"]}
        for case, commands in cases.items():
            with self.subTest(case=case):
                self.leftovers()
                self.debugfs(*commands())
                result, calls = self.run_mount()
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("not only for the leftovers of a cut", result.stdout)
                self.assertEqual(calls, ["check -fp card", "check -fn card"], result.stdout)
                self.assertFalse((self.root / "oos/oos-data-repair.log").exists())

if __name__ == "__main__":
    unittest.main()
