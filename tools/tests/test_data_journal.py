# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""oos-mount-data with e2fsprogs itself on a 16 MiB file in place of the data area: a first format gets its journal at
once, and one a cut stopped is finished by the build before the journal as well as by this one; a cut while a file is
replaced is replayed by the start's check where ext2 is left unmounted; and the journal added to an existing ext2 area
with `data.journal = on` survives a cut at any write, a failed read or write and a write the card lost. dd stops the
script in the middle of a write as in test_data_first_format; mount, umount and blockdev only note the call. Skipped,
by name, without e2fsck, mke2fs, tune2fs and debugfs. No card, no scope."""
import hashlib
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import test_data_first_format as first

ROOT = Path(__file__).resolve().parents[2]
AREA = first.AREA
TOOLS = ("e2fsck", "mke2fs", "tune2fs", "debugfs")
# main before the journal: its oos-mount-data is the build an update comes from and a rollback goes back to
BEFORE = "be02b561b"
SCRIPT = "rootfs/initramfs/bin/oos-mount-data"


def e2fsprogs():
    """The four tools, those beside e2fsck first (another mke2fs may come earlier on PATH), or None."""
    path = os.environ["PATH"] + ":/usr/sbin:/sbin:/opt/homebrew/opt/e2fsprogs/sbin"
    found = shutil.which("e2fsck", path=path)
    tools = {tool: shutil.which(tool, path=f"{Path(found).parent}:{path}") for tool in TOOLS} if found else {}
    return tools if tools and all(tools.values()) else None


E2FSPROGS = e2fsprogs()
FILES = {"oos-ui.setup": 3000, "setups/one.setup": 1500, "cal/ch1.cal": 9000, "shots/a.png": 70000}


def patched(text, anchor, addition):
    assert text.count(anchor) == 1, anchor
    return text.replace(anchor, anchor + addition)


# first.DD, and: LOSE=N reports the N-th card write done without writing it (a card that dropped it), FAIL_WRITE=N
# fails it, FAIL_READ=N fails the N-th read of the whole area
DD = patched(first.DD, 'open("writes", "w").write(str(writes))\n',
             '    if os.environ.get("LOSE") == str(writes):\n        sys.exit(0)\n'
             '    if os.environ.get("FAIL_WRITE") == str(writes):\n        sys.exit(1)\n')
DD = patched(DD, 'data = source.read(bs * count) if count is not None else source.read()\n',
             'if "of" not in ops and count == 256:\n'
             '    reads = int(open("reads").read()) + 1 if os.path.exists("reads") else 1\n'
             '    open("reads", "w").write(str(reads))\n'
             '    if os.environ.get("FAIL_READ") == str(reads):\n        sys.exit(1)\n')


def blob(name, size):
    return hashlib.shake_256(name.encode()).digest(size)


def journaled(image):
    return image[1024 + 92] & 4 != 0


@unittest.skipUnless(E2FSPROGS, "no e2fsprogs (e2fsck, mke2fs, tune2fs, debugfs): the journal of /oos is not tested")
class Journal(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = root = Path(directory.name)
        for sub in ("bin", "sys-block", "tmp", "files", "oos/setups"):
            (root / sub).mkdir(parents=True)
        fakes = {name: body for name, body in first.FAKES.items() if name in ("date", "wc", "mkdir", "df")}
        fakes["dd"] = DD
        fakes["mount"] = "#!/bin/sh\necho mount >> trace"
        fakes["umount"] = "#!/bin/sh\necho umount >> trace"
        fakes["blockdev"] = '#!/bin/sh\n[ "$1" = --flushbufs ] && echo flush >> trace && [ -z "$FAIL_FLUSH" ]'
        fakes["oos-conf"] = '#!/bin/sh\n[ "$1" = data.journal ] && echo "$DATA_JOURNAL"'
        # FAIL_COPY=N: the N-th check of the copy in RAM finds it damaged
        fakes["e2fsck"] = (f'#!/bin/sh\necho "check $*" >> trace\ncase "$*" in *"$TMPDIR"/*)\n'
                           '\tn=$(($(cat copies 2>/dev/null || echo 0) + 1)); echo $n > copies\n'
                           '\t[ "$FAIL_COPY" = $n ] && exit 4 ;;\nesac\n'
                           f'exec {E2FSPROGS["e2fsck"]} "$@"')
        fakes["mke2fs-e2fsprogs"] = f'#!/bin/sh\nexec {E2FSPROGS["mke2fs"]} "$@"'
        fakes["tune2fs-e2fsprogs"] = f'#!/bin/sh\necho tune2fs >> trace\nexec {E2FSPROGS["tune2fs"]} "$@"'
        for name, body in fakes.items():
            (root / "bin" / name).write_text(body + "\n")
            (root / "bin" / name).chmod(0o700)
        for name, text in {"mounts": "", "uuid": first.UUID + "\n", "sys-block/start": "123456\n",
                           "sys-block/size": "32768\n",
                           "board": "OOS_OOSDATA_LBA=123456\nOOS_OOSDATA_SECTORS=32768\n"}.items():
            (root / name).write_text(text)
        (root / "script").write_text(self.harnessed((ROOT / SCRIPT).read_text()))

    def harnessed(self, source):
        for old, new in (("P=/dev/mmcblk0p1", "P=card"), ("S=/sys/class/block/mmcblk0p1", "S=sys-block"),
                         ("[ -b $P ]", "[ -f $P ]"), ("/proc/mounts", "mounts"),
                         ("RANDOM_UUID=/proc/sys/kernel/random/uuid", "RANDOM_UUID=uuid")):
            self.assertIn(old, source)
            source = source.replace(old, new)
        # the journal's own lines, which the build before it lacks
        for old, new in (("[ ! -d /oos/setups ]", "[ ! -d oos/setups ]"),
                         ("find /oos -type f ! -path '/oos/lost+found/*'",
                          "find oos -type f ! -path 'oos/lost+found/*'"),
                         (">> /oos/oos-data-repair.log", ">> oos/oos-data-repair.log")):
            self.assertTrue(old in source or "no_owner_data" not in source or "repair" in old, old)
            source = source.replace(old, new)
        return source

    def tool(self, name, *args, image, check=True):
        env = dict(os.environ, MKE2FS_CONFIG="/nonexistent", E2FSPROGS_FAKE_TIME=first.NOW)
        return subprocess.run([E2FSPROGS[name], *args, str(image)], cwd=self.root, env=env, capture_output=True,
                              check=check)

    made = {}

    def ext2(self, path, *options, big=0):
        """A clean ext2 area with FILES, a deleted file's bytes left in its free blocks, and BIG bytes more."""
        key = (options, big)
        if key not in self.made:
            path.write_bytes(bytes(AREA))
            self.tool("mke2fs", "-q", "-F", "-t", "ext2", "-b", "1024", *options, "-L", "oosdata", image=path)
            commands = ["mkdir setups", "mkdir cal", "mkdir shots"]
            for name, size in dict(FILES, deleted=2_000_000, big=big).items():
                (self.root / "files" / name.replace("/", "_")).write_bytes(blob(name, size))
                commands.append(f"write files/{name.replace('/', '_')} {name}")
            commands.insert(-1, "rm deleted")
            (self.root / "commands").write_text("\n".join(commands if big else commands[:-1]) + "\n")
            self.tool("debugfs", "-w", "-f", "commands", image=path)
            self.assertEqual(self.tool("e2fsck", "-fn", image=path, check=False).returncode, 0)
            self.made[key] = path.read_bytes()
        path.write_bytes(self.made[key])

    def run_mount(self, script="script", **env):
        root = self.root
        (root / "trace").write_text("")
        for name in ("writes", "reads", "copies"):
            (root / name).unlink(missing_ok=True)
        environment = dict(os.environ, PATH=f"{root / 'bin'}:{os.environ['PATH']}", OOS_BOARD_FILE="./board",
                           HOST_PATH=os.environ["PATH"],
                           TMPDIR=str(root / "tmp"), CUT="", DATA_JOURNAL="", LC_ALL="C")
        environment.update(env)
        result = subprocess.run(["sh", script], cwd=root, env=environment, capture_output=True, text=True,
                                timeout=300)
        return result, (root / "trace").read_text().splitlines()

    def cut(self, script="script", **env):
        result, _ = self.run_mount(script, **env)
        self.assertEqual(result.returncode, -9, result.stdout + result.stderr)

    def card(self):
        return (self.root / "card").read_bytes()

    def assert_clean(self, result, journal=True):
        out = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, out)
        self.assertEqual(self.tool("e2fsck", "-fn", image=self.root / "card", check=False).returncode, 0, out)
        if journal is not None:
            self.assertEqual(journaled(self.card()), journal, out)

    def assert_whole(self, result, journal=True):
        """Mounted, clean, every file as it was written, with or without a journal (None: either)."""
        self.assert_clean(result, journal)
        for name, size in FILES.items():
            cat = self.tool("debugfs", "-R", f"cat {name}", image=self.root / "card")
            self.assertEqual(cat.stdout, blob(name, size), name)

    def test_a_first_format_gets_its_journal_at_once(self):
        (self.root / "oos/setups").rmdir()
        (self.root / "card").write_bytes(bytes(AREA))
        result, calls = self.run_mount()
        self.assert_clean(result)
        others = [c for c in calls if not c.startswith("check")]
        self.assertEqual(others[:5], [*first.FORMAT, "flush"], result.stdout)
        self.assertEqual(others[5:8], ["mount", "umount", "tune2fs"], result.stdout)
        self.assertEqual(others[-3:], ["write 2 2", "flush", "mount"], result.stdout)

    # The intent of a first format names the bytes of main's mke2fs options: a first format cut under one build is
    # finished by the other, an update's trial start and its rollback alike; the journal follows on the next start of
    # this build, as on any area that has not finished a start
    def test_an_interrupted_first_format_is_finished_by_the_build_before_and_by_this_one(self):
        old = subprocess.run(["git", "-C", str(ROOT), "show", f"{BEFORE}:{SCRIPT}"], capture_output=True, text=True)
        if old.returncode != 0:
            self.skipTest(f"no {BEFORE} in this clone: the first format across builds is not tested")
        (self.root / "old").write_text(self.harnessed(old.stdout))
        (self.root / "oos/setups").rmdir()
        for cut_by, finished_by in (("script", "old"), ("old", "script")):
            for write in (2, 3):
                with self.subTest(cut_by=cut_by, write=write):
                    (self.root / "card").write_bytes(bytes(AREA))
                    self.cut(cut_by, CUT=f"{write}:700")
                    result, calls = self.run_mount(finished_by)
                    self.assertIn("finishing the interrupted first format", result.stdout)
                    self.assert_clean(result, journal=finished_by == "script")
                    result, _ = self.run_mount()
                    self.assert_clean(result)

    # The fault seen on a unit: oos-ui replaced its setup file, and the cut left the new inode written but not the
    # directory entry. The journal holds the whole step, and the check replays it; on ext2 e2fsck -p drops the entry of
    # the old file and stops at the new one, which the repair of the leftovers of a cut puts into lost+found
    # (test_data_repair.py).
    def test_a_cut_replace_is_replayed_with_a_journal_and_repaired_into_lost_found_without(self):
        for journal in (False, True):
            with self.subTest(journal=journal):
                card = self.root / "card"
                self.ext2(card, *(("-O", "has_journal", "-J", "size=1") if journal else ()))
                before = self.card()
                new = blob("new setup", 4000)
                (self.root / "files/new").write_bytes(new)
                (self.root / "commands").write_text("write files/new oos-ui.setup.tmp\nrm oos-ui.setup\n"
                                                    "ln oos-ui.setup.tmp oos-ui.setup\nunlink oos-ui.setup.tmp\n")
                self.tool("debugfs", "-w", "-f", "commands", image=card)
                after = self.card()
                directory = self.tool("debugfs", "-R", "blocks /", image=card).stdout.split()
                changed = [b for b in range(AREA // 1024) if before[b * 1024:(b + 1) * 1024] !=
                           after[b * 1024:(b + 1) * 1024]]
                torn = bytearray(before)
                for b in changed:
                    if str(b).encode() not in directory:
                        torn[b * 1024:(b + 1) * 1024] = after[b * 1024:(b + 1) * 1024]
                card.write_bytes(torn)
                if journal:
                    transaction = b"".join(after[b * 1024:(b + 1) * 1024] for b in changed)
                    (self.root / "files/blocks").write_bytes(transaction)
                    blocks = ",".join(map(str, changed))
                    (self.root / "commands").write_text(f"jo\njw -b {blocks} files/blocks\njc\n")
                    self.tool("debugfs", "-w", "-f", "commands", image=card)
                result, calls = self.run_mount()
                if journal:
                    self.assertEqual(calls[-1], "mount", result.stdout)
                    self.assertEqual(self.tool("debugfs", "-R", "cat oos-ui.setup", image=card).stdout, new)
                else:
                    self.assertEqual(calls[-1], "mount", result.stdout)
                    self.assertIn("oos-mount-data: repaired after a cut", result.stdout)
                    found = self.tool("debugfs", "-R", "ls -p lost+found", image=card).stdout.decode().split("/#")[1:]
                    self.assertEqual(len(found), 1, found)
                    cat = self.tool("debugfs", "-R", f"cat lost+found/#{found[0].split('/')[0]}", image=card)
                    self.assertEqual(cat.stdout, new)

    def test_an_ext2_area_gets_no_journal_without_the_setting(self):
        self.ext2(self.root / "card")
        result, calls = self.run_mount()
        self.assert_whole(result, journal=False)
        self.assertEqual([c for c in calls if not c.startswith("check")], ["mount"], result.stdout)

    def converted(self):
        """The calls of an uncut conversion of the ext2 area with FILES, which this leaves on the card."""
        self.ext2(self.root / "card")
        result, calls = self.run_mount(DATA_JOURNAL="on")
        self.assert_whole(result)
        return result, calls

    def test_the_setting_adds_the_journal_with_the_primary_superblock_last_and_once(self):
        result, calls = self.converted()
        others = [c for c in calls if not c.startswith("check")]
        writes = [c.split() for c in others if c.startswith("write")]
        self.assertEqual(others[:3], ["mount", "umount", "tune2fs"], result.stdout)
        self.assertEqual(others[3:], [" ".join(w) for w in writes] + ["flush", "mount"], result.stdout)
        self.assertEqual(writes[-1], ["write", "2", "2"])
        self.assertFalse([w for w in writes[:-1] if int(w[1]) <= 3 and int(w[1]) + int(w[2]) > 2])
        self.assertIn("adding a journal", result.stdout)
        result, calls = self.run_mount(DATA_JOURNAL="on")
        self.assert_whole(result)
        self.assertEqual([c for c in calls if not c.startswith("check")], ["mount"], result.stdout)

    # Every state a cut of the conversion leaves, among them each "write N done, N+1 not started", is one the next
    # start's e2fsck -p takes, without a person; the files stay, and the setting, still on, finishes the journal
    def test_a_cut_at_any_write_of_the_conversion_ends_with_the_journal(self):
        _, calls = self.converted()
        writes = [c.split() for c in calls if c.startswith("write")]
        cases = [(n, keep) for n, (_, _, count) in enumerate(writes, 1) for keep in (0, int(count) * 256)]
        cases += [(len(writes), keep) for keep in (1, 93, 300, 600)]
        for write, keep in cases:
            with self.subTest(write=write, keep=keep):
                self.ext2(self.root / "card")
                self.cut(CUT=f"{write}:{keep}", DATA_JOURNAL="on")
                result, calls = self.run_mount(DATA_JOURNAL="on")
                self.assert_whole(result)
                self.assertEqual([c for c in calls if not c.startswith("check")][0], "mount", result.stdout)

    # Nothing that goes wrong in the conversion leaves /oos down: the area is checked and mounted as it is, and the
    # next start tries again
    def test_a_failure_in_the_conversion_mounts_the_area_as_it_is(self):
        _, calls = self.converted()
        last = len([c for c in calls if c.startswith("write")])
        cases = {"FAIL_COPY=1": "is not clean, no journal added", "FAIL_COPY=2": "adding the journal failed",
                 "FAIL_READ=1": "cannot be read whole, no journal added",
                 "FAIL_WRITE=1": "write error, the journal is not complete",
                 f"FAIL_WRITE={last}": "write error in the superblock",
                 "LOSE=1": "does not read back", f"LOSE={last}": "does not read back",
                 "FAIL_FLUSH=1": "cannot drop the buffers"}
        for case, message in cases.items():
            with self.subTest(case=case):
                self.ext2(self.root / "card")
                name, value = case.split("=")
                result, calls = self.run_mount(DATA_JOURNAL="on", **{name: value})
                self.assertIn(message, result.stdout)
                # a lost write, or one the read-back could not see, leaves either state, as a cut does
                self.assert_whole(result, journal=None if name in ("LOSE", "FAIL_FLUSH") else False)
                self.assertEqual(calls[-1], "mount", result.stdout)
                if name in ("FAIL_COPY", "FAIL_READ"):
                    self.assertFalse([c for c in calls if c.startswith("write")], result.stdout)
                result, _ = self.run_mount(DATA_JOURNAL="on")
                self.assert_whole(result)

    # Only an area without owner data gets the journal unasked: a first format whose journal failed is left to the key
    # once a start has finished on it, and an area with a file on it is never taken for an empty one
    def test_an_area_with_owner_data_gets_the_journal_only_with_the_setting(self):
        self.ext2(self.root / "card")
        (self.root / "oos/setups").rmdir()
        result, _ = self.run_mount(FAIL_WRITE="1")
        self.assertIn("gets its journal only with data.journal = on", result.stdout)
        self.assert_whole(result, journal=False)
        (self.root / "oos/setups").mkdir()
        result, calls = self.run_mount()
        self.assert_whole(result, journal=False)
        self.assertEqual([c for c in calls if not c.startswith("check")], ["mount"], result.stdout)
        for owner_file in ("cal/ch1.cal", "system.conf"):
            with self.subTest(owner_file=owner_file):
                self.ext2(self.root / "card")
                shutil.rmtree(self.root / "oos")
                (self.root / "oos" / owner_file).parent.mkdir(parents=True, exist_ok=True)
                (self.root / "oos" / owner_file).write_text("owner data\n")
                result, calls = self.run_mount()
                self.assert_whole(result, journal=False)
                self.assertEqual([c for c in calls if not c.startswith("check")], ["mount"], result.stdout)
                result, calls = self.run_mount(DATA_JOURNAL="on")
                self.assert_whole(result)
        (self.root / "oos/lost+found").mkdir()
        (self.root / "oos/lost+found/#12").write_text("found\n")
        for name in ("cal/ch1.cal", "system.conf"):
            (self.root / "oos" / name).unlink(missing_ok=True)
        self.ext2(self.root / "card")
        result, _ = self.run_mount()
        self.assert_whole(result)

    def test_an_area_with_less_than_1_mib_left_stays_ext2(self):
        self.ext2(self.root / "card", big=13_000_000)
        result, calls = self.run_mount(DATA_JOURNAL="on")
        self.assertIn("less than 1 MiB would stay free, no journal added", result.stdout)
        self.assert_whole(result, journal=False)
        self.assertFalse([c for c in calls if c.startswith("write")])


if __name__ == "__main__":
    unittest.main()
