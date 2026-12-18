# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""oos-mount-data's first format survives a cut at any write: an ordinary file in place of the area, a dd that can stop
the script in the middle of a write (a power loss), and a stand-in for e2fsprogs' mke2fs that makes the same bytes from
the same UUID, hash seed and time. The host's cmp, awk, sha256sum, od, sed and tr do the rest. No card, no scope."""
import hashlib
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SECTOR = 512
AREA = 32768 * SECTOR
NOW = "1765262400"
BACKUP_SUPERBLOCK = 8193 * 1024

# Stands in for mke2fs: a superblock with the ext magic at 1024 and a backup at 8193 KiB, both with runs of zeros
# inside, from nothing but its arguments and E2FSPROGS_FAKE_TIME. NONDET=1 adds the process id (a build that makes
# other bytes), SECTOR0=1 writes into sector 0.
MKE2FS = f"#!{sys.executable}" + r"""
import hashlib, os, sys
args = sys.argv[1:]
uuid = args[args.index("-U") + 1]
seed = args[args.index("-E") + 1]
salt = f"{uuid} {seed} {os.environ['E2FSPROGS_FAKE_TIME']} {os.getpid() if os.environ.get('NONDET') == '1' else ''}"
def block(n, at):
    out = b"".join(hashlib.sha256(f"{salt} {at} {i}".encode()).digest() + bytes(32) for i in range(n // 64))
    return out[:56] + b"\x53\xef" + out[58:] if at in (1024, %d) else out
with open("trace", "a") as trace:
    trace.write("make\n")
with open(args[-1], "r+b") as image:
    for at, n in ((1024, 1024), (2048, 6144), (%d, 1024), (%d + 4096, 2048)):
        image.seek(at)
        image.write(block(n, at))
    if os.environ.get("SECTOR0") == "1":
        image.seek(100)
        image.write(b"x")
""" % (BACKUP_SUPERBLOCK, BACKUP_SUPERBLOCK, BACKUP_SUPERBLOCK)

# dd with the operands the script uses. A write to the area must flush the card (conv=notrunc,fsync) and is traced as
# "write FIRST COUNT" (sectors); CUT=N:K stops the N-th such write after K bytes and kills the script, as a power loss
# would. Without conv=notrunc it truncates its output, as GNU dd does.
DD = f"#!{sys.executable}" + r"""
import os, signal, sys
ops = dict(arg.split("=", 1) for arg in sys.argv[1:])
assert set(ops) <= {"if", "of", "bs", "skip", "seek", "count", "conv"}, ops
assert ops.get("conv", "notrunc") in ("notrunc", "notrunc,fsync"), ops
assert ops.get("of") != "card" or ops.get("conv") == "notrunc,fsync", ops
bs, skip, seek = int(ops.get("bs", 512)), int(ops.get("skip", 0)), int(ops.get("seek", 0))
count = int(ops["count"]) if "count" in ops else None
if ops.get("if") == "/dev/zero":
    data = bytes(bs * count)
else:
    source = open(ops["if"], "rb") if "if" in ops else sys.stdin.buffer
    source.seek(skip * bs) if skip else None
    data = source.read(bs * count) if count is not None else source.read()
if "of" not in ops:
    sys.stdout.buffer.write(data)
    sys.exit(0)
if ops["of"] == "card":
    with open("trace", "a") as trace:
        trace.write(f"write {seek} {count}\n")
    writes = int(open("writes").read()) + 1 if os.path.exists("writes") else 1
    open("writes", "w").write(str(writes))
    cut = os.environ.get("CUT", "")
    if cut and int(cut.split(":")[0]) == writes:
        data = data[: int(cut.split(":")[1])]
        with open("card", "r+b") as card:
            card.seek(seek * bs)
            card.write(data)
        os.kill(os.getppid(), signal.SIGKILL)
        sys.exit(1)
mode = "r+b" if "notrunc" in ops.get("conv", "") and os.path.exists(ops["of"]) else "wb"
with open(ops["of"], mode) as out:
    out.seek(seek * bs)
    out.write(data)
"""

FAKES = {
    "mke2fs-e2fsprogs": MKE2FS,
    "dd": DD,
    "date": f"#!/bin/sh\necho {NOW}",
    "wc": '#!/bin/sh\nPATH=$HOST_PATH\nwc "$@" | tr -d " "',
    "e2fsck": "#!/bin/sh\necho check >> trace",
    "mount": "#!/bin/sh\necho mount >> trace",
    "mkdir": "#!/bin/sh\nexit 0",
    "df": "#!/bin/sh\nexit 0",
}
UUID = "0b9f8a52-3c1e-4d7a-9a51-6a2e4c0f7d11"
FORMAT = ["write 0 1", "write 4 32764", "write 1 3", "write 0 1"]
FINISH = FORMAT[1:]
ADMITTED = ["check", "mount"]


class FirstFormat(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = root = Path(directory.name)
        for sub in ("bin", "sys-block", "tmp"):
            (root / sub).mkdir()
        for name, body in FAKES.items():
            (root / "bin" / name).write_text(body + "\n")
            (root / "bin" / name).chmod(0o700)
        for name, text in {"mounts": "", "uuid": UUID + "\n", "sys-block/start": "123456\n",
                           "sys-block/size": "32768\n",
                           "board": "OOS_OOSDATA_LBA=123456\nOOS_OOSDATA_SECTORS=32768\n"}.items():
            (root / name).write_text(text)
        (root / "card").write_bytes(bytes(AREA))
        source = (ROOT / "rootfs/initramfs/bin/oos-mount-data").read_text()
        for old, new in (("P=/dev/mmcblk0p1", "P=card"), ("S=/sys/class/block/mmcblk0p1", "S=sys-block"),
                         ("[ -b $P ]", "[ -f $P ]"), ("/proc/mounts", "mounts"),
                         ("RANDOM_UUID=/proc/sys/kernel/random/uuid", "RANDOM_UUID=uuid")):
            self.assertIn(old, source)
            source = source.replace(old, new)
        (root / "script").write_text(source)

    def run_mount(self, **env):
        root = self.root
        (root / "trace").write_text("")
        (root / "writes").unlink(missing_ok=True)
        environment = dict(os.environ, PATH=f"{root / 'bin'}:{os.environ['PATH']}", OOS_BOARD_FILE="./board",
                           HOST_PATH=os.environ["PATH"], TMPDIR=str(root / "tmp"), CUT="", NONDET="0", SECTOR0="0", LC_ALL="C")
        environment.update(env)
        result = subprocess.run(["sh", "script"], cwd=root, env=environment, capture_output=True, text=True,
                                timeout=120)
        return result, (root / "trace").read_text().splitlines()

    def card(self):
        return (self.root / "card").read_bytes()

    def image(self):
        """What the stand-in makes from the UUID (also the seed) and the time, by itself on a zero file."""
        path = self.root / "expected"
        path.write_bytes(bytes(AREA))
        env = dict(os.environ, E2FSPROGS_FAKE_TIME=NOW)
        subprocess.run([str(self.root / "bin/mke2fs-e2fsprogs"), "-U", UUID, "-E", f"hash_seed={UUID},nodiscard",
                        str(path)], cwd=self.root, env=env, check=True)
        return path.read_bytes()

    def assert_formatted(self, result, calls, before):
        out = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, out)
        self.assertEqual(calls[-2:], ADMITTED, out)
        self.assertEqual(self.card()[SECTOR:], self.image()[SECTOR:], out)

    def assert_refused(self, result, calls, before, message):
        out = result.stdout + result.stderr
        self.assertEqual(result.returncode, 1, out)
        self.assertIn(message, result.stdout)
        self.assertFalse([c for c in calls if c.startswith("write") or c in ADMITTED], out)
        self.assertEqual(self.card(), before, out)

    def cut(self, write, keep):
        result, _ = self.run_mount(CUT=f"{write}:{keep}")
        self.assertEqual(result.returncode, -9, result.stdout + result.stderr)

    def test_a_zero_area_is_formatted_in_order(self):
        result, calls = self.run_mount()
        self.assertEqual(calls, ["make", *FORMAT, *ADMITTED], result.stdout + result.stderr)
        self.assert_formatted(result, calls, None)
        self.assertEqual(self.card()[:SECTOR], bytes(SECTOR))

    # Break it catches: a format that keeps the intent until the end, writes the primary superblock early, or cannot
    # take up its own half-written filesystem again
    def test_a_cut_after_the_intent_is_finished_on_the_next_start(self):
        cases = [(1, SECTOR)]
        cases += [(2, keep) for keep in (0, 1, 1500, BACKUP_SUPERBLOCK - 2048 + 30, (AREA - 4 * SECTOR) - 1)]
        cases += [(3, keep) for keep in (0, 1, 600, 3 * SECTOR)]
        cases += [(4, keep) for keep in (0, 10, 23, 200, SECTOR)]
        for write, keep in cases:
            with self.subTest(write=write, keep=keep):
                (self.root / "card").write_bytes(bytes(AREA))
                self.cut(write, keep)
                self.assertNotIn("mount", (self.root / "trace").read_text().splitlines())
                result, calls = self.run_mount()
                self.assert_formatted(result, calls, None)
                if self.card()[:23] == b"OOSDATA:first-format:v1"[:23]:
                    self.fail("intent left on a mounted area")
                if write < 4 or keep == 0:
                    self.assertEqual(calls, ["make", *FINISH, *ADMITTED], result.stdout)
                    self.assertEqual(self.card()[:SECTOR], bytes(SECTOR))
                else:
                    # the intent was being cleared: the filesystem is whole and is checked as it is
                    self.assertEqual(calls, ADMITTED, result.stdout)

    # A cut that zeroed bytes of the intent other than its first: the marker stays, the filesystem is complete
    def test_a_partly_cleared_intent_beside_a_filesystem_is_checked_as_it_is(self):
        self.cut(4, 0)
        card = bytearray(self.card())
        card[40:200] = bytes(160)
        self.assertTrue(card.startswith(b"OOSDATA:first-format:v1"))
        self.put(card)
        result, calls = self.run_mount()
        self.assertEqual(calls, ADMITTED, result.stdout + result.stderr)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.card(), bytes(card))

    def test_a_cut_before_the_intent_formats_again(self):
        self.cut(1, 0)
        result, calls = self.run_mount()
        self.assertEqual(calls, ["make", *FORMAT, *ADMITTED], result.stdout + result.stderr)

    # Not finished: a cut while the intent sector itself was written leaves a part of it, foreign as any other byte
    def test_a_torn_intent_is_left_alone(self):
        self.cut(1, 100)
        before = self.card()
        result, calls = self.run_mount()
        self.assert_refused(result, calls, before, "neither ext2 nor empty")

    def started(self):
        """An area with the intent and part of the filesystem, as a cut leaves it."""
        self.cut(2, 1500)
        self.assertTrue(self.card().startswith(b"OOSDATA:first-format:v1\n"))
        return bytearray(self.card())

    def put(self, card):
        (self.root / "card").write_bytes(bytes(card))
        return bytes(card)

    # Break it catches: the intent alone taken as permission to write over what else is in the area, and a byte check
    # that starts after sector 1 (512: its first byte, 1023: its last, 1024: the first of the superblock)
    def test_foreign_bytes_under_an_intent_are_left_alone(self):
        image = self.image()
        for at in (SECTOR, 2 * SECTOR - 1, 2 * SECTOR, 4 << 20, 1080, BACKUP_SUPERBLOCK + 56, AREA - 1):
            with self.subTest(at=at):
                (self.root / "card").write_bytes(bytes(AREA))
                card = self.started()
                card[at] = (image[at] + 1) % 256 or 1
                before = self.put(card)
                result, calls = self.run_mount()
                self.assert_refused(result, calls, before, "a first format with bytes it does not write")

    def test_an_intent_that_is_not_exact_is_left_alone(self):
        card = self.started()
        card[SECTOR - 1] = 1
        before = self.put(card)
        result, calls = self.run_mount()
        self.assert_refused(result, calls, before, "neither ext2 nor empty")
        (self.root / "card").write_bytes(bytes(AREA))
        card = self.started()
        text = bytes(card[:SECTOR]).replace(b"sha256=", b"sha256=0", 1)[:SECTOR]
        before = self.put(text + bytes(card[SECTOR:]))
        result, calls = self.run_mount()
        self.assert_refused(result, calls, before, "neither ext2 nor empty")

    # Break it catches: finishing with bytes that a later build makes differently
    def test_a_build_that_makes_other_bytes_is_left_alone(self):
        before = bytes(self.started())
        result, calls = self.run_mount(NONDET="1")
        self.assert_refused(result, calls, before, "another filesystem than the interrupted first format")

    def test_a_filesystem_that_writes_sector_0_is_not_written(self):
        result, calls = self.run_mount(SECTOR0="1")
        self.assert_refused(result, calls, bytes(AREA), "making the filesystem failed, nothing written")

    # Break it catches: a first format that starts on a partition, or a board description, with fewer sectors than the
    # layout it must make, and a message that does not show the gap first
    def test_a_geometry_smaller_than_the_layout_is_refused_before_any_access(self):
        for have, board, short in ((32767, 32768, 1), (16384, 16384, 16384), (32768, 16384, 16384), (32767, 32767, 1)):
            with self.subTest(have=have, board=board):
                (self.root / "sys-block/size").write_text(f"{have}\n")
                (self.root / "board").write_text(f"OOS_OOSDATA_LBA=123456\nOOS_OOSDATA_SECTORS={board}\n")
                before = self.card()
                result, calls = self.run_mount()
                self.assert_refused(result, calls, before, f"is {short} sectors short: the layout needs 32768")
                self.assertEqual(calls, [])


if __name__ == "__main__":
    unittest.main()
