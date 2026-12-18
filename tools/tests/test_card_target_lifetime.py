# SPDX-License-Identifier: GPL-2.0-or-later
"""Exercise the host card commands with regular images and a changing opener."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

BOOT = Path(__file__).resolve().parents[2] / "boot"


def load_script(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), BOOT / f"{name}.py")
    script = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(script)
    return script


class CardTargetLifetime(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.install = load_script("card-install")
        cls.switch = importlib.import_module("switch")
        cls.bootimg = load_script("oos-bootimg")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.first = root / "opened.img"
        self.second = root / "target.img"
        self.source = root / "source.img"
        self.backups = root / "backups"
        layout = dict(PARM_LBA=1, BOOT_LBA=4, BOOT_SECTORS=2, RECOVERY_LBA=8,
                      BACKUP_LBA=20, RECOVERY_SECTORS=8)
        self.board = self.install.BOARD | {
            "OOS_" + key: str(value) for key, value in layout.items() if key != "RECOVERY_SECTORS"
        } | {"OOS_IMAGE_SECTORS": str(layout["RECOVERY_SECTORS"])}
        for script in (self.install, self.switch):
            patches = mock.patch.multiple(
                script, BOARD=self.board, **{key: value for key, value in layout.items() if hasattr(script, key)}
            )
            patches.start()
            self.addCleanup(patches.stop)
        self.parm, self.boot, self.recovery, self.fallback = (
            layout[key] * self.install.SECTOR for key in ("PARM_LBA", "BOOT_LBA", "RECOVERY_LBA", "BACKUP_LBA")
        )
        self.boot_size = layout["BOOT_SECTORS"] * self.install.SECTOR
        self.recovery_size = layout["RECOVERY_SECTORS"] * self.install.SECTOR
        self.modes = []
        self.handles = []

    def fixture(self, marker, boot=b"KRNL", recovery=b"KRNL", fallback=b""):
        image = bytearray(marker * (self.fallback + self.boot_size + self.install.SECTOR))
        parm = ("PARM " + self.board["OOS_PARM_MARKS"]).encode()
        image[self.parm:self.parm + len(parm)] = parm
        image[self.boot:self.boot + len(boot)] = boot
        image[self.recovery:self.recovery + len(recovery)] = recovery
        image[self.fallback:self.fallback + self.boot_size] = fallback.ljust(self.boot_size, b"\0")
        return image

    def cards(self, first, second):
        self.first.write_bytes(first)
        self.second.write_bytes(second)

    def invoke(self, script, action, *options):
        def open_target(path, mode):
            self.assertEqual(Path(path), self.second)
            target = self.second if self.modes else self.first
            self.modes.append(mode)
            handle = open_card(target, mode)
            self.handles.append(handle)
            return handle

        open_card = script.open_card
        argv = [script.__file__, action, str(self.second), *map(str, options)]
        with mock.patch.object(script, "open_card", side_effect=open_target), mock.patch.object(sys, "argv", argv), \
                redirect_stdout(io.StringIO()):
            script.main()

    def android_image(self):
        bi = self.bootimg
        header = bytearray(bi.pad(bi.HDR.pack(b"ANDROID!", 4, bi.KERNEL_ADDR, 0, bi.RAMDISK_ADDR, 0,
                                              0, 0, bi.PAGE, 0, 0, b"test", b"", b"", b"")))
        kernel = b"test"
        header[bi.ID_OFFSET:bi.ID_OFFSET + 32] = bi.image_id(header, kernel, b"", b"")
        return bytes(header) + kernel

    def assert_card_result(self, expected, other, mode="r+b"):
        self.assertEqual(self.first.read_bytes(), expected)
        self.assertEqual(self.second.read_bytes(), other)
        self.assertEqual(self.modes, [mode])
        self.assertTrue(all(handle.closed for handle in self.handles))

    def assert_backup(self, first):
        backup, = self.backups.glob("recovery-*.bin")
        self.assertEqual(backup.read_bytes(), first[self.recovery:self.recovery + self.recovery_size])

    def test_restore_writes_to_the_card_that_was_backed_up(self):
        first, second = self.fixture(b"A"), self.fixture(b"B")
        self.cards(first, second)
        data = b"KRNL restored"
        self.source.write_bytes(data)
        self.invoke(self.install, "restore", "--backup", self.source, "--backup-dir", self.backups, "--execute")
        expected = first.copy()
        expected[self.recovery:self.recovery + self.install.SECTOR] = data.ljust(self.install.SECTOR, b"\0")
        self.assert_backup(first)
        self.assert_card_result(expected, second)

    def test_install_fallback_and_arm_write_to_the_card_that_was_backed_up(self):
        first, second = self.fixture(b"A"), self.fixture(b"B")
        self.cards(first, second)
        data = self.android_image()
        self.source.write_bytes(data)
        self.invoke(self.install, "install", "--image", self.source, "--backup-dir", self.backups, "--execute",
                    "--fallback-stock", "--arm")
        expected = first.copy()
        padded = self.bootimg.pad(data, self.install.SECTOR)
        expected[self.recovery:self.recovery + len(padded)] = padded
        expected[self.fallback:self.fallback + self.boot_size] = first[self.boot:self.boot + self.boot_size]
        expected[self.boot:self.boot + 4] = b"OOSK"
        self.assert_backup(first)
        self.assert_card_result(expected, second)

    def test_arm_refusal_reports_verified_recovery_and_leaves_boot_alone(self):
        first, second = self.fixture(b"A"), self.fixture(b"B")
        self.cards(first, second)
        data = self.android_image()
        self.source.write_bytes(data)
        stderr = io.StringIO()
        with redirect_stderr(stderr), self.assertRaises(SystemExit) as error:
            self.invoke(self.install, "install", "--image", self.source, "--backup-dir", self.backups,
                        "--execute", "--arm")
        self.assertIn("the start of backup is not a copy of the stock boot image", stderr.getvalue())
        self.assertEqual(str(error.exception), "OOS selection failed (exit 1); recovery is already written and verified")
        expected = first.copy()
        padded = self.bootimg.pad(data, self.install.SECTOR)
        expected[self.recovery:self.recovery + len(padded)] = padded
        self.assert_backup(first)
        self.assert_card_result(expected, second)

    def test_switch_writes_both_selectors_to_the_checked_card(self):
        first = self.fixture(b"A", boot=b"OOSK", fallback=b"BAKK")
        second = self.fixture(b"B", boot=b"OOSK", fallback=b"BAKK")
        self.cards(first, second)
        self.invoke(self.switch, "stock", "--execute")
        expected = first.copy()
        expected[self.boot:self.boot + 4] = expected[self.fallback:self.fallback + 4] = b"KRNL"
        self.assert_card_result(expected, second)

    def test_install_dry_run_uses_read_only_card_and_creates_no_backup(self):
        first, second = self.fixture(b"A"), self.fixture(b"B")
        self.cards(first, second)
        self.source.write_bytes(self.android_image())
        self.invoke(self.install, "install", "--image", self.source, "--backup-dir", self.backups,
                    "--fallback-stock", "--arm")
        self.assertFalse(self.backups.exists())
        self.assert_card_result(first, second, mode="rb")

    def test_switch_dry_run_and_show_use_read_only_card(self):
        # backup holds the stock fallback copy: all of boot (switch.py oos refuses less)
        first = self.fixture(b"A", recovery=b"ANDROID!", fallback=b"KRNL" + b"A" * (self.boot_size - 4))
        second = self.fixture(b"B")
        self.cards(first, second)
        for action, options in (("oos", ()), ("show", ("--execute",))):
            with self.subTest(action=action):
                self.modes.clear()
                self.invoke(self.switch, action, *options)
                self.assert_card_result(first, second, mode="rb")
