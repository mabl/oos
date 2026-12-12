# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The image's oos-part, which finds a partition of a card of our own with U-Boot by its GPT name for oos-mount-data,
oos-mount-rigol and oos-oneshot, and oos-mount-data's refusal to format such a card. Offline, on a made-up sysfs and
partition files in a temporary folder; no card, no scope."""
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
sys.path.insert(0, os.path.join(ROOT, "boot"))
import boardconf  # noqa: E402

BOARD = boardconf.load()
BOARD_FILE = os.path.join(ROOT, "rootfs", "board", BOARD["OOS_BOARD"], "etc", "oos-board")
BIN = os.path.join(ROOT, "rootfs", "initramfs", "bin")
MIB = 1 << 20
# the full card's partitions (name, start, sectors) as the image build lays them out and writes them to the board file
LAYOUT = [("loader1", 64, 8000), ("oos-boot", 8064, 128), ("loader2", 16384, 8192), ("oos-image", 188416, 131072),
          ("oos-rollback", 385024, 131072), ("oosdata", 516096, 524288), ("rigol", 1040384, 1024000)]
# the card's sectors: 1 MiB after the last partition, then the backup GPT
CARD = 1040384 + 1024000 + 2048 + 34
# the layout as a board file gives the data partitions: oosdata at its place, at least 16 MiB; rigol anywhere after
# the image regions, at least 500 MiB
VARIABLE = [(n, s, c) if n not in ("oosdata", "rigol") else
            (n, {"oosdata": "516096", "rigol": "516096+"}[n], {"oosdata": "32768+", "rigol": "1024000+"}[n])
            for n, s, c in LAYOUT]


class BootBanner(unittest.TestCase):
    def test_only_the_stock_card_offers_a_return_to_stock(self):
        with tempfile.TemporaryDirectory() as tmp:
            board = os.path.join(tmp, "oos-board")
            for backend in ("stock-recovery", "uboot"):
                with open(board, "w") as f:
                    f.write("OOS_BOOT_BACKEND=" + backend + "\n")
                text = subprocess.check_output(["sh", os.path.join(BIN, "oos-info")],
                                               env=dict(os.environ, OOS_BOARD_FILE=board), text=True,
                                               stderr=subprocess.DEVNULL)
                self.assertEqual("U-Boot starts OOS" in text, backend == "uboot")
                self.assertEqual("stock:" in text, backend == "stock-recovery")
                self.assertEqual("oos-boot-oos-again" in text, backend == "stock-recovery")


class Card(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = tmp.name
        self.sys = os.path.join(self.tmp, "sys")
        self.dev = os.path.join(self.tmp, "dev")
        self.bin = os.path.join(self.tmp, "bin")
        self.calls = os.path.join(self.tmp, "calls")
        for d in (self.dev, self.bin):
            os.makedirs(d)
        # what would change the card: each records that it ran, and fails
        for tool in ("mke2fs", "mkfs.ext2", "e2fsck", "mount"):
            p = os.path.join(self.bin, tool)
            with open(p, "w") as f:
                f.write(f'#!/bin/sh\necho {tool} "$@" >> "{self.calls}"\nexit 1\n')
            os.chmod(p, 0o755)

    def board(self, controller=None, parts=None):
        p = os.path.join(self.tmp, "oos-board")
        parts = LAYOUT if parts is None else parts
        with open(BOARD_FILE) as src, open(p, "w") as f:
            f.write(src.read())
            f.write("\n# --- generated: later lines win\nOOS_BOOT_BACKEND=uboot\n")
            f.write(f"OOS_CARD_CONTROLLER={BOARD['OOS_CARD_CONTROLLER'] if controller is None else controller}\n")
            f.write("OOS_GPT_PARTS='" + " ".join(f"{n}:{s}:{c}" for n, s, c in parts) + "'\n")
        return p

    def disk(self, parts, disk="mmcblk0", controller=None, host=None, sectors=CARD):
        """The disk's sysfs entries (its controller, its size and its partitions) and a file for it and for each
        partition. `host`: the controller's directory, `<controller>.mmc` without it."""
        host = os.path.join(self.sys, "devices", "platform",
                            host or f"{controller or BOARD['OOS_CARD_CONTROLLER']}.mmc", "mmc_host", "mmc0", "mmc0:0001")
        os.makedirs(host, exist_ok=True)
        top = os.path.join(self.sys, "block", disk)
        os.makedirs(top)
        os.symlink(host, os.path.join(top, "device"))
        with open(os.path.join(top, "size"), "w") as f:
            f.write(f"{sectors}\n")
        open(os.path.join(self.dev, disk), "wb").close()
        self.partitions(parts, disk)

    def partitions(self, parts, disk="mmcblk0", first=1):
        """Partitions `first`, `first` + 1, ... of `disk`, as the kernel adds them one after the other."""
        top = os.path.join(self.sys, "block", disk)
        for i, (name, start, size) in enumerate(parts, first):
            d = os.path.join(top, f"{disk}p{i}")
            os.makedirs(d)
            with open(os.path.join(d, "uevent"), "w") as f:
                f.write(f"MAJOR=179\nMINOR={i}\nDEVNAME={disk}p{i}\nDEVTYPE=partition\nPARTN={i}\nPARTNAME={name}\n")
            for key, value in (("partition", i), ("start", start), ("size", size)):
                with open(os.path.join(d, key), "w") as f:
                    f.write(f"{value}\n")
            open(os.path.join(self.dev, f"{disk}p{i}"), "wb").close()

    def no_disks(self):
        shutil.rmtree(self.sys, ignore_errors=True)
        shutil.rmtree(self.dev)
        os.makedirs(self.dev)

    def run_script(self, script, *args, board=None):
        env = dict(os.environ, OOS_BOARD_FILE=board or self.board(), OOS_SYS=self.sys, OOS_DEVDIR=self.dev,
                   OOS_BIN=BIN, OOS_TEST="1", OOS_CARD_WAIT="0", PATH=self.bin + os.pathsep + os.environ["PATH"])
        return subprocess.run(["sh", os.path.join(BIN, script), *args], env=env, capture_output=True, text=True)

    def part(self, name, board=None):
        return self.run_script("oos-part", name, board=board)

    def refused(self, name, reason, board=None):
        r = self.part(name, board)
        self.assertEqual(r.returncode, 1, r.stdout)
        self.assertEqual(r.stdout, "")
        self.assertIn(reason, r.stderr)

    def nothing_ran(self):
        self.assertFalse(os.path.exists(self.calls), open(self.calls).read() if os.path.exists(self.calls) else "")


class OosPart(Card):
    def test_every_partition_of_the_layout_is_found(self):
        self.disk(LAYOUT)
        for i, (name, _, _) in enumerate(LAYOUT, 1):
            r = self.part(name)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), os.path.join(self.dev, f"mmcblk0p{i}"))

    def test_a_name_the_layout_does_not_list_is_refused(self):
        self.disk(LAYOUT + [("extra", 3000000, 2048)])
        self.refused("extra", "not a partition of the card's layout")
        self.refused("", "no partition name given")

    def test_a_board_file_without_a_layout_is_refused(self):
        self.disk(LAYOUT)
        self.refused("oosdata", "not a partition of the card's layout", board=self.board(parts=[]))

    def test_a_missing_partition_is_refused(self):
        self.disk([p for p in LAYOUT if p[0] != "oosdata"])
        self.refused("oosdata", "no partition of mmcblk0 has this name")

    def test_two_partitions_of_the_name_are_refused(self):
        self.disk([p if p[0] != "rigol" else ("oosdata",) + p[1:] for p in LAYOUT])
        self.refused("oosdata", "more than one partition of mmcblk0 has this name")
        self.refused("rigol", "no partition of mmcblk0 has this name")

    def test_an_unreadable_uevent_is_refused_not_skipped(self):
        # two partitions named oosdata, the second one's uevent unreadable: it could be the duplicate
        self.disk(LAYOUT + [("oosdata", 3000000, 2048)])
        os.unlink(os.path.join(self.sys, "block", "mmcblk0", f"mmcblk0p{len(LAYOUT) + 1}", "uevent"))
        self.refused("oosdata", f"cannot read the uevent of mmcblk0p{len(LAYOUT) + 1}")
        # one read without DEVNAME is no proof either
        with open(os.path.join(self.sys, "block", "mmcblk0", f"mmcblk0p{len(LAYOUT) + 1}", "uevent"), "w") as f:
            f.write("MAJOR=179\n")
        self.refused("oosdata", "has no DEVNAME")

    def test_a_partition_without_a_name_does_not_match(self):
        self.disk(LAYOUT + [("", 3000000, 2048)])
        u = os.path.join(self.sys, "block", "mmcblk0", f"mmcblk0p{len(LAYOUT) + 1}", "uevent")
        with open(u) as f:
            text = f.read().replace("PARTNAME=\n", "")
        with open(u, "w") as f:
            f.write(text)
        r = self.part("oosdata")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), os.path.join(self.dev, "mmcblk0p6"))

    def test_entries_that_are_not_partitions_do_not_count(self):
        # a directory of the disk without a `partition` file (as sysfs has queue/, holders/, ...)
        self.disk(LAYOUT)
        os.makedirs(os.path.join(self.sys, "block", "mmcblk0", "mmcblk0p99"))
        r = self.part("oosdata")
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_a_moved_or_resized_partition_is_refused(self):
        for start, size in ((516096 + 2048, 524288), (516096, 524288 * 2), (516096, 32768)):
            with self.subTest(start=start, size=size):
                self.no_disks()
                self.disk([p if p[0] != "oosdata" else ("oosdata", start, size) for p in LAYOUT])
                self.refused("oosdata", f"is at sector:size {start}:{size}, the card's layout says 516096:524288")

    def test_only_the_boot_card_counts(self):
        # mmcblk0 on another controller, and the partition only on another disk
        self.disk(LAYOUT, controller="ffff0000")
        self.refused("oosdata", "mmcblk0 is not the boot card")
        self.no_disks()
        self.disk([p for p in LAYOUT if p[0] != "oosdata"])
        self.disk(LAYOUT, disk="mmcblk1")
        self.refused("oosdata", "no partition of mmcblk0 has this name")

    def test_a_card_that_comes_late_is_waited_for(self):
        env = dict(os.environ, OOS_BOARD_FILE=self.board(), OOS_SYS=self.sys, OOS_DEVDIR=self.dev, OOS_TEST="1",
                   OOS_CARD_WAIT="25")
        p = subprocess.Popen(["sh", os.path.join(BIN, "oos-part"), "oosdata"], env=env, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, text=True)
        time.sleep(0.5)
        self.disk(LAYOUT)
        out, err = p.communicate(timeout=10)
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(out.strip(), os.path.join(self.dev, "mmcblk0p6"))
        # no card at all: refused once the wait is over
        self.no_disks()
        self.refused("oosdata", "no card mmcblk0")

    def test_the_controller_is_a_whole_component_of_the_device_path(self):
        # Break it catches: a substring match, which takes a card on another controller whose address or name merely
        # contains the board's (or is contained in it)
        c = BOARD["OOS_CARD_CONTROLLER"]
        for host, ok in ((c, True), (f"{c}.mmc", True), (f"{c}.dwmmc", True), (f"{c}-other", False),
                         (f"x{c}.mmc", False), (f"{c}0.mmc", False)):
            with self.subTest(host=host):
                self.no_disks()
                self.disk(LAYOUT, host=host)
                if ok:
                    self.assertEqual(self.part("oosdata").returncode, 0)
                else:
                    self.refused("oosdata", "mmcblk0 is not the boot card")
        # a board file that names only part of the controller's address
        self.no_disks()
        self.disk(LAYOUT)
        self.refused("oosdata", "mmcblk0 is not the boot card", board=self.board(controller=c[:-1]))

    def test_a_name_the_layout_lists_twice_is_refused(self):
        self.disk(LAYOUT)
        self.refused("oosdata", "named more than once", board=self.board(parts=LAYOUT + [("oosdata", 3000000, 2048)]))

    def test_a_malformed_layout_entry_is_refused(self):
        self.disk(LAYOUT)
        for start, size in (("516096", "+"), ("+516096", "524288"), ("516096", "524288:1"), ("0x7e000", "524288"),
                            ("516096", "")):
            with self.subTest(start=start, size=size):
                bad = [p if p[0] != "oosdata" else ("oosdata", start, size) for p in LAYOUT]
                self.refused("oosdata", "not START:SECTORS", board=self.board(parts=bad))

    def test_a_uevent_that_names_another_device_is_refused(self):
        self.disk(LAYOUT)
        u = os.path.join(self.sys, "block", "mmcblk0", "mmcblk0p6", "uevent")
        with open(u) as f:
            text = f.read().replace("DEVNAME=mmcblk0p6", "DEVNAME=mmcblk1p6")
        with open(u, "w") as f:
            f.write(text)
        self.refused("oosdata", "the uevent of mmcblk0p6 names the device mmcblk1p6")

    def test_a_partition_beyond_the_card_or_over_another_is_refused(self):
        self.disk(LAYOUT, sectors=CARD - 2048 - 34 - 1)
        self.refused("rigol", "does not lie within the card")
        self.assertEqual(self.part("oosdata").returncode, 0)
        # oosdata's table entry reaching into rigol's
        self.no_disks()
        self.disk([p if p[0] != "oosdata" else ("oosdata", 516096, 524288 + 8) for p in LAYOUT])
        self.refused("oosdata", "overlaps another partition of mmcblk0 (at 1040384:1024000)",
                     board=self.board(parts=VARIABLE))

    def test_data_partitions_of_another_size_are_found_where_the_layout_allows(self):
        # Break it catches: an image built for another size of oosdata that cannot mount /oos (nor so reach its
        # update state, the trial and the rollback image) on a card made for the default size, or /rigol after it
        board = self.board(parts=VARIABLE)
        for mib in (16, 256, 512, 4096):
            with self.subTest(oosdata_mib=mib):
                sectors = mib * 2048
                self.no_disks()
                layout = [p if p[0] not in ("oosdata", "rigol") else
                          (p[0], 516096 if p[0] == "oosdata" else 516096 + sectors,
                           sectors if p[0] == "oosdata" else 1024000) for p in LAYOUT]
                self.disk(layout, sectors=516096 + sectors + 1024000 + 2048 + 34)
                for name, n in (("oosdata", 6), ("rigol", 7), ("oos-image", 4), ("oos-boot", 2)):
                    r = self.part(name, board)
                    self.assertEqual(r.returncode, 0, r.stderr)
                    self.assertEqual(r.stdout.strip(), os.path.join(self.dev, f"mmcblk0p{n}"))

    def test_least_values_still_bound_a_data_partition(self):
        board = self.board(parts=VARIABLE)
        for name, start, size, reason in (
            ("oosdata", 516096 + 2048, 524288, "the card's layout says 516096:32768+"),
            ("oosdata", 516096, 32767, "the card's layout says 516096:32768+"),
            ("rigol", 385024 + 131072 - 2048, 1024000, "the card's layout says 516096+:1024000+"),
            ("rigol", 1040384, 1024000 - 1, "the card's layout says 516096+:1024000+"),
        ):
            with self.subTest(name=name, start=start, size=size):
                self.no_disks()
                parts = [p if p[0] != name else (name, start, size) for p in LAYOUT]
                if name == "rigol":
                    # out of oosdata's way, so that only the least values decide
                    parts = [p if p[0] != "oosdata" else ("oosdata", 1100000, 32768) for p in parts]
                self.disk(parts)
                self.refused(name, f"is at sector:size {start}:{size}, {reason}", board=board)
        # the fixed partitions stay exact under the same board file
        self.no_disks()
        self.disk([p if p[0] != "oos-image" else ("oos-image", 188416, 131072 + 2048) for p in LAYOUT])
        self.refused("oos-image", "the card's layout says 188416:131072", board=board)

    def test_a_partition_the_kernel_adds_later_is_waited_for(self):
        # Break it catches: the wait that ended at the first partition of the card, so that a lookup while the kernel
        # still adds them refused a partition that came a moment later
        self.disk(LAYOUT[:3])
        env = dict(os.environ, OOS_BOARD_FILE=self.board(), OOS_SYS=self.sys, OOS_DEVDIR=self.dev, OOS_TEST="1",
                   OOS_CARD_WAIT="25")
        p = subprocess.Popen(["sh", os.path.join(BIN, "oos-part"), "oosdata"], env=env, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, text=True)
        time.sleep(0.5)
        self.partitions(LAYOUT[3:], first=4)
        out, err = p.communicate(timeout=10)
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(out.strip(), os.path.join(self.dev, "mmcblk0p6"))

    def test_a_card_that_cannot_be_read_is_refused(self):
        # the read of the first sector that the partition scan ends before
        self.disk(LAYOUT)
        os.unlink(os.path.join(self.dev, "mmcblk0"))
        self.refused("oosdata", "cannot read")

    def test_a_board_file_without_a_controller_is_refused(self):
        self.disk(LAYOUT)
        self.refused("oosdata", "names no card controller", board=self.board(controller=""))

    def test_a_partition_without_its_device_is_refused(self):
        self.disk(LAYOUT)
        os.unlink(os.path.join(self.dev, "mmcblk0p6"))
        self.refused("oosdata", "no block device")


class MountData(Card):
    def oosdata(self, data):
        """The partition file of `oosdata` (partition 6), with `data` in it."""
        p = os.path.join(self.dev, "mmcblk0p6")
        with open(p, "wb") as f:
            f.write(data)
        return p

    def test_an_unformatted_partition_is_left_alone(self):
        # zero where the stock card's check looks (16 MiB) and data further in: not formatted, not changed
        self.disk(LAYOUT)
        data = bytes(16 * MIB) + b"OOS-TEST-MARKER" + bytes(MIB)
        p = self.oosdata(data)
        r = self.run_script("oos-mount-data")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("holds no ext2 file system", r.stdout)
        self.assertNotIn("formatting the", r.stdout)
        self.nothing_ran()
        with open(p, "rb") as f:
            self.assertEqual(f.read(), data)

    def test_a_partition_oos_part_refuses_is_left_alone(self):
        self.disk([p if p[0] != "rigol" else ("oosdata",) + p[1:] for p in LAYOUT])
        data = bytes(16 * MIB) + b"OOS-TEST-MARKER"
        p = self.oosdata(data)
        r = self.run_script("oos-mount-data")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("no usable GPT partition oosdata", r.stdout)
        self.assertIn("more than one partition", r.stderr)
        self.nothing_ran()
        with open(p, "rb") as f:
            self.assertEqual(f.read(), data)

    def test_a_first_format_intent_is_not_finished(self):
        # the stock card's record of an interrupted first format, at the start of an otherwise empty partition: on a
        # card of our own it is no reason to write, the partition is refused like any without a file system
        self.disk(LAYOUT)
        intent = b"OOSDATA:first-format:v1\nuuid=00000000-0000-4000-8000-000000000000\n"
        data = intent + bytes(16 * MIB - len(intent))
        p = self.oosdata(data)
        r = self.run_script("oos-mount-data")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("holds no ext2 file system", r.stdout)
        self.assertNotIn("finishing", r.stdout)
        self.nothing_ran()
        with open(p, "rb") as f:
            self.assertEqual(f.read(), data)

    def test_a_file_system_is_checked_and_mounted_and_gets_no_journal(self):
        # ext2 without a journal (the image build's): checked and mounted as on the stock card, but never converted,
        # also not with data.journal = on, which the log says
        self.disk(LAYOUT)
        data = bytearray(16 * MIB)
        data[1080:1082] = b"\x53\xef"
        p = self.oosdata(bytes(data))
        for tool, body in (("e2fsck", "exit 0"), ("mount", "exit 0"), ("mkdir", "exit 0"), ("umount", "exit 1"),
                           ("tune2fs-e2fsprogs", "exit 1"), ("oos-conf", "echo on"), ("df", "echo x x x 1M x")):
            path = os.path.join(self.bin, tool)
            with open(path, "w") as f:
                f.write(f'#!/bin/sh\necho {tool} "$@" >> "{self.calls}"\n{body}\n')
            os.chmod(path, 0o755)
        r = self.run_script("oos-mount-data")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("data.journal = on adds no journal to a card of our own", r.stdout)
        with open(self.calls) as f:
            calls = f.read().splitlines()
        self.assertEqual(calls[:3], [f"e2fsck -fp {p}", "mkdir -p /oos", f"mount -t ext4 -o noatime {p} /oos"])
        self.assertIn("oos-conf data.journal", calls)
        self.assertFalse([c for c in calls if c.split()[0] in ("umount", "tune2fs-e2fsprogs")], calls)
        with open(p, "rb") as f:
            self.assertEqual(f.read(), bytes(data))


class OneShot(Card):
    """oos-oneshot on a card of our own: the start count reset in oos-boot (partition 2), reported only when the
    sector read back is the fresh one."""
    FRESH = b"OOSB" + bytes(508)

    def oos_boot(self, data):
        p = os.path.join(self.dev, "mmcblk0p2")
        with open(p, "wb") as f:
            f.write(data)
        return p

    def fake_dd(self, on_write):
        """dd that runs the real one for reads and, for a write (of=), does `on_write` instead."""
        real = shutil.which("dd")
        p = os.path.join(self.bin, "dd")
        with open(p, "w") as f:
            f.write(f'#!/bin/sh\ncase "$*" in *of=*) cat > /dev/null; {on_write};; esac\nexec {real} "$@"\n')
        os.chmod(p, 0o755)

    def oneshot(self):
        log = os.path.join(self.tmp, "log")
        env = dict(os.environ, OOS_BOARD_FILE=self.board(), OOS_SYS=self.sys, OOS_DEVDIR=self.dev, OOS_BIN=BIN,
                   OOS_TEST="1", OOS_CARD_WAIT="0", OOS_LOG=log, PATH=self.bin + os.pathsep + os.environ["PATH"])
        r = subprocess.run(["sh", os.path.join(BIN, "oos-oneshot")], env=env, capture_output=True, text=True)
        with open(log) as f:
            return r.returncode, f.read()

    def test_the_count_is_reset_to_a_fresh_sector_and_read_back(self):
        # a count, garbage after it and data in the next sector: the first sector becomes "OOSB", 0, zeros
        self.disk(LAYOUT)
        rest = b"NEXT-SECTOR" * 40
        p = self.oos_boot(b"OOSB\x05\x00\x00\x00" + os.urandom(504) + rest)
        code, log = self.oneshot()
        self.assertEqual(code, 0, log)
        self.assertIn("oos-oneshot: start count reset (read back)", log)
        with open(p, "rb") as f:
            self.assertEqual(f.read(), self.FRESH + rest)

    def test_a_failed_write_is_reported(self):
        self.disk(LAYOUT)
        data = b"OOSB\x03\x00\x00\x00" + bytes(504)
        p = self.oos_boot(data)
        self.fake_dd("exit 1")
        code, log = self.oneshot()
        self.assertEqual(code, 1)
        self.assertIn("START COUNT NOT RESET (write to", log)
        self.assertNotIn("start count reset", log)
        with open(p, "rb") as f:
            self.assertEqual(f.read(), data)

    def test_a_write_that_did_not_reach_the_card_is_reported(self):
        # dd says it wrote, but the sector still holds the old count: the read-back finds it
        self.disk(LAYOUT)
        data = b"OOSB\x03\x00\x00\x00" + bytes(504)
        p = self.oos_boot(data)
        self.fake_dd("exit 0")
        code, log = self.oneshot()
        self.assertEqual(code, 1)
        self.assertIn("START COUNT NOT RESET (read-back of", log)
        with open(p, "rb") as f:
            self.assertEqual(f.read(), data)

    def test_a_partition_oos_part_refuses_is_left_alone(self):
        self.disk([p if p[0] != "loader2" else ("oos-boot",) + p[1:] for p in LAYOUT])
        data = b"OOSB\x03\x00\x00\x00" + bytes(504)
        p = self.oos_boot(data)
        code, log = self.oneshot()
        self.assertEqual(code, 1)
        self.assertIn("no usable oos-boot partition, start count not reset", log)
        with open(p, "rb") as f:
            self.assertEqual(f.read(), data)


if __name__ == "__main__":
    unittest.main()
