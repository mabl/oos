# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The side-install tools on the stock card stop on a failed safety step: card-install.py refuses a card that ends
before the stock layout does, and switch.py oos refuses a `backup` that is not a copy of the stock `boot`. Offline, on
sparse card images in a temporary folder; no card, no scope."""
import contextlib
import datetime
import io
import os
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_boardconf import BOARD, ROOT, SECTOR, load_script, parm  # noqa: E402

BOOT_LBA, BOOT_SECTORS = int(BOARD["OOS_BOOT_LBA"]), int(BOARD["OOS_BOOT_SECTORS"])
RECOVERY_LBA, BACKUP_LBA = int(BOARD["OOS_RECOVERY_LBA"]), int(BOARD["OOS_BACKUP_LBA"])
SWITCH = os.path.join(ROOT, "boot", "switch.py")
CARD_INSTALL = os.path.join(ROOT, "boot", "card-install.py")


def stock_boot(tag=1):
    """A stand-in for the stock `boot` partition: `KRNL`, then something in the first and the last sector."""
    b = bytearray(BOOT_SECTORS * SECTOR)
    b[:8] = b"KRNL" + struct.pack("<I", 0x1000)
    b[8:16] = bytes([tag]) * 8
    b[-8:] = bytes([tag]) * 8
    return bytes(b)


def tiny_dtb():
    """A device tree with only the root node (no /chosen/bootargs)."""
    struct_block = struct.pack(">I", 1) + b"\0\0\0\0" + struct.pack(">II", 2, 9)
    off_struct = 40
    total = off_struct + len(struct_block)
    return struct.pack(">10I", 0xd00dfeed, total, off_struct, total, 0, 17, 16, 0, 0, len(struct_block)) + struct_block


def oos_image():
    bi = load_script("oosbootimg", os.path.join(ROOT, "boot", "oos-bootimg.py"))
    kernel = bytearray(4096)
    kernel[0x38:0x3c] = b"ARM\x64"
    with contextlib.redirect_stderr(io.StringIO()):
        return bi.build(bytes(kernel), tiny_dtb(), bi.mini_ramdisk())


class Tools(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = os.path.join(self.tmp.name, "card.img")
        with open(self.path, "wb") as f:
            f.truncate((BACKUP_LBA + 2 * BOOT_SECTORS) * SECTOR)
        self.poke(int(BOARD["OOS_PARM_LBA"]), parm())
        self.poke(BOOT_LBA, stock_boot())

    def poke(self, lba, b):
        with open(self.path, "r+b") as f:
            f.seek(lba * SECTOR)
            f.write(b)

    def peek(self, lba, n):
        with open(self.path, "rb") as f:
            f.seek(lba * SECTOR)
            return f.read(n)

    def run_main(self, path, name, args, patches=()):
        """main() of the script with these arguments; (exit code, output, the script's module)."""
        m = load_script(name, path)
        out = io.StringIO()
        code = 0
        with contextlib.ExitStack() as st:
            for attr, value in patches:
                st.enter_context(mock.patch.object(m, attr, value))
            st.enter_context(mock.patch.object(sys, "argv", [path] + args))
            st.enter_context(contextlib.redirect_stdout(out))
            try:
                m.main()
            except SystemExit as e:
                code = e.code if isinstance(e.code, int) else 1
                out.write(str(e.code))
        return code, out.getvalue(), m

    # ---- switch.py ------------------------------------------------------------------------------------------
    def switch(self, *args):
        return subprocess.run([sys.executable, "-I", SWITCH, *args, self.path], capture_output=True, text=True)

    def test_switch_oos_needs_the_stock_copy_in_backup(self):
        self.poke(RECOVERY_LBA, oos_image())
        # no copy, a different one, and one that differs only in its last sector: refused, nothing written
        for name, bak in (("empty", None), ("other", stock_boot(2)), ("last sector", stock_boot()[:-8] + bytes(8))):
            if bak is not None:
                self.poke(BACKUP_LBA, bak)
            r = self.switch("oos", "--execute")
            self.assertNotEqual(r.returncode, 0, name)
            self.assertIn("not a copy of the stock boot image", r.stderr, name)
            self.assertEqual(self.peek(BOOT_LBA, 4), b"KRNL", name)
        self.poke(BACKUP_LBA, stock_boot())
        r = self.switch("oos", "--execute")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("written and verified", r.stdout)
        self.assertEqual(self.peek(BOOT_LBA, 4), b"OOSK")
        # with OOS selected `boot` differs from the copy in its magic only
        r = self.switch("oos")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("already set", r.stdout)

    # ---- card-install.py ------------------------------------------------------------------------------------
    def install(self, *extra, patches=()):
        img = os.path.join(self.tmp.name, "oos.img")
        with open(img, "wb") as f:
            f.write(oos_image())
        args = ["install", self.path, "--image", img, "--backup-dir", os.path.join(self.tmp.name, "backups"),
                "--execute", *extra]
        return self.run_main(CARD_INSTALL, "card_install", args, patches)

    def test_card_install_refuses_a_truncated_card(self):
        # the card ends one sector into recovery, then one sector into boot: nothing written, nothing saved, no arm
        for end, extra in ((RECOVERY_LBA + 1, ()), (BOOT_LBA + 1, ("--fallback-stock", "--arm"))):
            with open(self.path, "r+b") as f:
                f.truncate(end * SECTOR)
            with open(self.path, "rb") as f:
                before = f.read()
            arm = mock.Mock()
            code, out, _ = self.install(*extra, patches=[("switch", arm)])
            self.assertNotEqual(code, 0, out)
            self.assertIn("nothing written", out)
            with open(self.path, "rb") as f:
                self.assertEqual(f.read(), before, end)
            arm.select_boot.assert_not_called()
            self.assertFalse(os.path.exists(os.path.join(self.tmp.name, "backups")))

    def test_card_install_never_overwrites_a_saved_recovery(self):
        # the stock recovery saved first, then the OOS image an install in the same second saves: two files
        stock_recovery = b"KRNL stock recovery"
        self.poke(RECOVERY_LBA, stock_recovery)
        when = mock.Mock(wraps=datetime.datetime)
        when.now.return_value = datetime.datetime(2026, 11, 28, 12, 0, 0)
        for _ in range(2):
            code, out, m = self.install(patches=[("datetime", mock.Mock(datetime=when))])
            self.assertEqual(code, 0, out)
        bdir = os.path.join(self.tmp.name, "backups")
        self.assertEqual(sorted(os.listdir(bdir)), ["recovery-20261128-120000-2.bin", "recovery-20261128-120000.bin"])
        with open(os.path.join(bdir, "recovery-20261128-120000.bin"), "rb") as f:
            self.assertEqual(f.read(len(stock_recovery)), stock_recovery)

    def test_card_install_with_fallback_and_arm(self):
        code, out, _ = self.install("--fallback-stock", "--arm")
        self.assertEqual(code, 0, out)
        self.assertEqual(self.peek(BACKUP_LBA, BOOT_SECTORS * SECTOR), stock_boot())
        self.assertEqual(self.peek(BOOT_LBA, 4), b"OOSK")
        self.assertEqual(self.peek(RECOVERY_LBA, 8), b"ANDROID!")


class BootImageKernels(unittest.TestCase):
    """oos-bootimg.py packs an arm64 Image or, for a virtual machine, an x86_64 bzImage; nothing else."""

    def setUp(self):
        self.bi = load_script("oosbootimg", os.path.join(ROOT, "boot", "oos-bootimg.py"))

    def bzimage(self, xloadflags):
        k = bytearray(8192)
        k[0x202:0x206] = b"HdrS"
        k[0x236] = xloadflags
        return bytes(k)

    def test_an_x86_64_bzimage_is_packed(self):
        with contextlib.redirect_stderr(io.StringIO()):
            blob = self.bi.build(self.bzimage(1), tiny_dtb(), self.bi.mini_ramdisk(), raw_dtb=True)
        self.assertEqual(self.bi.parts(blob)[1], self.bzimage(1))

    def test_a_32_bit_bzimage_or_other_kernel_is_refused(self):
        for k in (self.bzimage(0), bytes(8192)):
            with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
                self.bi.build(k, tiny_dtb(), self.bi.mini_ramdisk(), raw_dtb=True)


if __name__ == "__main__":
    unittest.main()
