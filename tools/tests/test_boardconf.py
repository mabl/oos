# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The check of the stock partition table that guards every write to a card (boot/boardconf.py check_parm), and the
scripts that use it: card-install.py, switch.py, sdcard-layout.py and the image's oos-oneshot. Offline, on card
images in a temporary folder; no card, no scope."""
import contextlib
import functools
import importlib.util
import io
import os
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
sys.path.insert(0, os.path.join(ROOT, "boot"))
import boardconf  # noqa: E402

BOARD = boardconf.load()
SECTOR = 512
# the partitions of the stock table up to the data partition, as its CMDLINE writes them (upper case hex)
STOCK = ("0x00002000@0x00002000(uboot),0x00002000@0x00004000(trust),0x00002000@0x00006000(misc),"
         "0x00008000@0x00008000(resource),0x0000C000@0x00010000(kernel),0x00010000@0x0001C000(boot),"
         "0x00020000@0x0002C000(recovery),0x00038000@0x0004C000(backup),0x00400000@0x00084000(userdata)")


def parm(parts=STOCK, magic=b"PARM"):
    text = ("FIRMWARE_VER:7.1\nMACHINE: 3399\nCMDLINE: console=ttyFIQ0 mtdparts=rk29xxsd:" + parts + "\n").encode()
    return (magic + struct.pack("<I", len(text)) + text).ljust(2 * SECTOR, b"\0")


def load_script(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


class CheckParm(unittest.TestCase):
    def test_the_stock_table_passes(self):
        self.assertEqual(boardconf.check_parm(parm()), [])

    def test_the_marks_are_the_union_of_what_the_tools_checked(self):
        # backup: OOS keeps its previous image in the slot after it, and the update refuses a card without it (#288)
        marks = BOARD["OOS_PARM_MARKS"].split()
        for name in ("misc", "boot", "recovery", "backup"):
            self.assertTrue(any(m.endswith(f"({name})") for m in marks), name)

    def test_every_missing_mark_is_named(self):
        for m in BOARD["OOS_PARM_MARKS"].split():
            moved = STOCK.lower().replace(m.lower(), m.lower().replace("@0x", "@0x1"))
            self.assertEqual(boardconf.check_parm(parm(moved)), [m], m)

    def test_a_block_without_the_magic_fails(self):
        self.assertIn("PARM magic", boardconf.check_parm(parm(magic=b"KRNL")))
        self.assertIn("PARM magic", boardconf.check_parm(b"\0" * SECTOR))

    def test_case_and_nul_bytes_do_not_count(self):
        raw = parm(STOCK.lower(), magic=b"PaRM")
        self.assertEqual(boardconf.check_parm(raw), [])
        i = raw.index(b"(recovery)")
        self.assertEqual(boardconf.check_parm(raw[:i] + b"\0\0" + raw[i:]), [])


@functools.cache
def update_binary():
    import json
    result = subprocess.run(["cargo", "build", "--locked", "--bin", "oos-update", "--features", "oos-hal/sim",
                             "--message-format=json"],
                            cwd=os.path.join(ROOT, "fpgad"), capture_output=True, text=True, check=True)
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message.get("target", {}).get("name") == "oos-update":
            if message.get("executable"):
                return message["executable"]
    raise AssertionError("oos-update executable missing from build output")


class Scripts(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)

    def card(self, table, boot_magic=b"KRNL"):
        """A sparse card image with the PARM block and the start of `boot`."""
        p = os.path.join(self.tmp.name, "card.img")
        lba = int(BOARD["OOS_BOOT_LBA"])
        with open(p, "wb") as f:
            f.truncate((lba + 1) * SECTOR)
            f.seek(int(BOARD["OOS_PARM_LBA"]) * SECTOR)
            f.write(table)
            f.seek(lba * SECTOR)
            f.write(boot_magic.ljust(SECTOR, b"Z"))
            f.seek(int(BOARD["OOS_BCB_LBA"]) * SECTOR)
            f.write(b"boot-recovery".ljust(SECTOR, b"Q"))
        return p

    def test_the_tools_read_the_table_where_the_board_says(self):
        want = int(BOARD["OOS_PARM_LBA"])
        for name, path in (("card_install", "boot/card-install.py"), ("switch", "boot/switch.py"),
                           ("sdcard_layout", "tools/sdcard-layout.py")):
            self.assertEqual(load_script(name, os.path.join(ROOT, path)).PARM_LBA, want, path)

    def test_card_install_refuses_a_table_without_recovery(self):
        ci = load_script("card_install", os.path.join(ROOT, "boot", "card-install.py"))
        with open(self.card(parm()), "rb") as f, contextlib.redirect_stdout(io.StringIO()):
            ci.check_parm(f)
        with open(self.card(parm(STOCK.replace("(recovery)", "(other)"))), "rb") as f:
            with self.assertRaises(SystemExit) as e:
                ci.check_parm(f)
        self.assertIn("(recovery)", str(e.exception))

    def test_switch_refuses_a_table_without_recovery(self):
        run = [sys.executable, "-I", os.path.join(ROOT, "boot", "switch.py"), "show"]
        ok = subprocess.run(run + [self.card(parm())], capture_output=True, text=True)
        self.assertEqual(ok.returncode, 0, ok.stderr)
        bad = subprocess.run(run + [self.card(parm(STOCK.replace("(recovery)", "(other)")))],
                             capture_output=True, text=True)
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn("(recovery)", bad.stderr)

    def test_card_install_write_errors_keep_the_restore_hint(self):
        ci = load_script("card_install", os.path.join(ROOT, "boot", "card-install.py"))
        source = os.path.join(self.tmp.name, "recovery.bin")
        with open(source, "wb") as f:
            f.write(b"KRNL" + bytes(508))
        for area in ("recovery", "fallback"):
            def write(f, name, offset, data, board):
                if name == area:
                    raise OSError("card readback mismatch")

            argv = ["card-install.py", "restore", self.card(parm()), "--backup", source,
                    "--backup-dir", self.tmp.name, "--fallback-stock", "--execute"]
            with self.subTest(area=area), mock.patch.object(sys, "argv", argv), \
                    mock.patch.object(ci, "check_parm"), \
                    mock.patch.object(ci, "read", side_effect=[bytes(ci.RECOVERY_SECTORS * SECTOR),
                                                               b"KRNL" + bytes(ci.BOOT_SECTORS * SECTOR - 4),
                                                               bytes(ci.BOOT_SECTORS * SECTOR)]), \
                    mock.patch.object(ci, "write_checked", side_effect=write), \
                    contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(SystemExit) as error:
                    ci.main()
                self.assertIn("card readback mismatch", str(error.exception))
                self.assertIn("card-install.py restore TARGET --backup", str(error.exception))

    def test_card_install_reports_arm_refusal_after_verified_recovery(self):
        ci = load_script("card_install", os.path.join(ROOT, "boot", "card-install.py"))
        source = os.path.join(self.tmp.name, "recovery.bin")
        with open(source, "wb") as f:
            f.write(b"KRNL" + bytes(508))
        card = self.card(parm())
        # card-install.py reads all of recovery before it writes (a card that ends early is refused)
        os.truncate(card, (ci.RECOVERY_LBA + ci.RECOVERY_SECTORS) * SECTOR)
        argv = ["card-install.py", "restore", card, "--backup", source,
                "--backup-dir", self.tmp.name, "--arm", "--execute"]
        with mock.patch.object(sys, "argv", argv), mock.patch.object(ci, "write_checked") as write, \
                mock.patch.object(ci.switch, "select_boot", side_effect=SystemExit("selector refused")) as select, \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as stderr:
            with self.assertRaises(SystemExit) as error:
                ci.main()
        write.assert_called_once()
        select.assert_called_once_with(write.call_args.args[0], "oos", execute=True)
        self.assertIn("selector refused", stderr.getvalue())
        self.assertEqual(str(error.exception),
                         "OOS selection failed (exit 1); recovery is already written and verified")

    def oneshot(self, table, boot_magic, update=None, test=True):
        img = self.card(table, boot_magic)
        log = os.path.join(self.tmp.name, "log")
        env = dict(os.environ, OOS_DEV=img, OOS_LOG=log, OOS_UPDATE=update or update_binary(),
                   OOS_TEST="1" if test else "", OOS_BOARD_FILE=os.path.join(ROOT, "rootfs/board/dho/etc/oos-board"))
        r = subprocess.run(["sh", os.path.join(ROOT, "rootfs", "initramfs", "bin", "oos-oneshot")], env=env,
                           capture_output=True, text=True)
        with open(img, "rb") as f:
            f.seek(int(BOARD["OOS_BOOT_LBA"]) * SECTOR)
            sector = f.read(SECTOR)
            self.assertEqual(sector[4:], b"Z" * 508)
            f.seek(int(BOARD["OOS_BCB_LBA"]) * SECTOR)
            self.assertEqual(f.read(SECTOR), b"boot-recovery".ljust(SECTOR, b"Q"))
            f.seek(int(BOARD["OOS_PARM_LBA"]) * SECTOR)
            self.assertEqual(f.read(len(table)), table)
            magic = sector[:4]
        with open(log) as f:
            return r.returncode, f.read(), magic

    def test_oneshot_passes_the_stock_table(self):
        # boot already KRNL: the check passes and nothing is written
        code, log, magic = self.oneshot(parm(), b"KRNL")
        self.assertEqual(code, 0, log)
        self.assertIn("next boot: stock", log)
        self.assertIn("oos-update disarm succeeded", log)
        self.assertNotIn("shell fallback", log)
        self.assertEqual(magic, b"KRNL")

    def test_oneshot_refuses_a_table_without_recovery(self):
        code, log, magic = self.oneshot(parm(STOCK.replace("(recovery)", "(other)")), b"OOSK")
        self.assertEqual(code, 1)
        self.assertIn("unexpected partition table", log)
        self.assertEqual(magic, b"OOSK")

    def updater(self, code):
        path = os.path.join(self.tmp.name, "update")
        with open(path, "w") as f:
            f.write(f"#!/bin/sh\nexit {code}\n")
        os.chmod(path, 0o700)
        return path

    def test_oneshot_updater_restores_stock(self):
        code, log, magic = self.oneshot(parm(), b"OOSK")
        self.assertEqual((code, magic), (0, b"KRNL"), log)
        self.assertIn("oos-update disarm succeeded", log)
        self.assertNotIn("shell fallback", log)

    def test_oneshot_success_never_runs_fallback(self):
        code, log, magic = self.oneshot(b"bad table", b"OOSK", self.updater(0))
        self.assertEqual((code, magic), (0, b"OOSK"), log)
        self.assertIn("oos-update disarm succeeded", log)
        self.assertNotIn("shell fallback", log)

    def test_oneshot_fallback_when_updater_is_missing_or_fails(self):
        for update in (os.path.join(self.tmp.name, "missing"), self.updater(42)):
            for initial in (b"OOSK", b"KRNL"):
                with self.subTest(update=update, initial=initial):
                    code, log, magic = self.oneshot(parm(), initial, update)
                    # restored (or already stock) but not verified: rcS leaves panic restart off on 2
                    self.assertEqual((code, magic), (2, b"KRNL"), log)
                    self.assertIn("disarm failed", log)
                    self.assertIn("shell fallback", log)
                    self.assertIn("stock", log)

    def test_oneshot_fallback_keeps_layout_and_selector_guards(self):
        tables = [parm(magic=b"NOPE")]
        tables += [parm(STOCK.lower().replace(mark, "other")) for mark in BOARD["OOS_PARM_MARKS"].split()]
        for table in tables:
            with self.subTest(table=table):
                code, log, magic = self.oneshot(table, b"OOSK", self.updater(1))
                self.assertEqual((code, magic), (1, b"OOSK"), log)
                self.assertIn("unexpected partition table", log)
        code, log, magic = self.oneshot(parm(), b"XXXX", self.updater(1))
        self.assertEqual((code, magic), (1, b"XXXX"), log)
        self.assertIn("unexpected boot magic 'XXXX', left alone", log)

    def test_oneshot_fallback_refuses_images_without_explicit_test_mode(self):
        code, log, magic = self.oneshot(parm(), b"OOSK", self.updater(1), test=False)
        self.assertEqual((code, magic), (1, b"OOSK"), log)
        self.assertIn("card is not the SD card", log)


if __name__ == "__main__":
    unittest.main()
