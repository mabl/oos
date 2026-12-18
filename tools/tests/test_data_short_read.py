# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""oos-mount-data decides about the data area only from whole reads: with fake dd, mke2fs, e2fsck and mount, and
ordinary files in place of the partition and its sysfs entry. No card, no formatting, no scope."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SECTOR = 512
HEAD = 4 * SECTOR
AREA = 32768 * SECTOR

# dd answers the two reads the script makes: SECTOR_* for sectors 0-3 (intent and superblock), AREA_* for the whole
# area. *_BYTES is what it returns, *_STATUS its exit status. MAGIC=1 puts the ext superblock magic at 1024 + 56,
# FOREIGN=1 one non-zero byte at the start of the area. The scratch image of a first format is let through.
FAKES = {
    "dd": r"""case "$*" in
"if=card bs=512 count=4")
	echo "read sector" >> trace
	if [ "$MAGIC" = 1 ]; then { head -c 1080 /dev/zero; printf '\123\357'; head -c 966 /dev/zero; } > sector
	else head -c 2048 /dev/zero > sector; fi
	head -c "$SECTOR_BYTES" sector
	exit "$SECTOR_STATUS" ;;
"if=card bs=65536 count=256")
	echo "read area" >> trace
	if [ "$FOREIGN" = 1 ]; then { printf x; head -c $((AREA_BYTES - 1)) /dev/zero; }
	else head -c "$AREA_BYTES" /dev/zero; fi
	exit "$AREA_STATUS" ;;
"if=/dev/zero of="*" bs=65536 count=256") exit 0 ;;
*) echo "unexpected dd $*" >> trace; exit 99 ;;
esac""",
    # wc and tr are the system's, without the padding of the host's wc (BusyBox and GNU print a bare number); TR_FAIL=1
    # makes the zero scan fail before it emits anything
    "wc": 'PATH=$HOST_PATH\nwc "$@" | tr -d " "',
    "tr": '[ "$TR_FAIL" = 1 ] && exit 1\nPATH=$HOST_PATH\nexec tr "$@"',
    # the first format stops here: nothing reaches the card
    "mke2fs-e2fsprogs": 'echo format >> trace\nexit 1',
    "e2fsck": 'echo check >> trace',
    "mount": 'echo mount >> trace',
    "mkdir": "exit 0",
    "df": "exit 0",
}
ADMITTED = ["check", "mount"]


class DataAreaReads(unittest.TestCase):
    def run_mount(self, **fake):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        for sub in ("bin", "sys-block", "tmp"):
            (root / sub).mkdir()
        for name, body in FAKES.items():
            (root / "bin" / name).write_text("#!/bin/sh\n" + body + "\n")
            (root / "bin" / name).chmod(0o700)
        for name, text in {"card": "", "mounts": "", "trace": "", "uuid": "0b9f8a52-3c1e-4d7a-9a51-6a2e4c0f7d11\n", "sys-block/start": "123456\n",
                           "sys-block/size": "32768\n",
                           "board": "OOS_OOSDATA_LBA=123456\nOOS_OOSDATA_SECTORS=32768\n"}.items():
            (root / name).write_text(text)
        source = (ROOT / "rootfs/initramfs/bin/oos-mount-data").read_text()
        source = source.replace("P=/dev/mmcblk0p1", "P=card").replace("S=/sys/class/block/mmcblk0p1", "S=sys-block")
        source = source.replace("[ -b $P ]", "[ -f $P ]").replace("/proc/mounts", "mounts")
        source = source.replace("RANDOM_UUID=/proc/sys/kernel/random/uuid", "RANDOM_UUID=uuid")
        (root / "script").write_text(source)
        env = dict(os.environ, PATH=f"{root / 'bin'}:{os.environ['PATH']}", OOS_BOARD_FILE="./board",
                   TMPDIR=str(root / "tmp"), MAGIC="0", FOREIGN="0", TR_FAIL="0", SECTOR_BYTES=str(HEAD), SECTOR_STATUS="0",
                   HOST_PATH=os.environ["PATH"], AREA_BYTES=str(AREA), AREA_STATUS="0")
        env.update({key: str(value) for key, value in fake.items()})
        result = subprocess.run(["sh", "script"], cwd=root, env=env, capture_output=True, text=True, timeout=60)
        return result, (root / "trace").read_text().splitlines()

    def refused(self, reads, message, **fake):
        result, calls = self.run_mount(**fake)
        self.assertEqual(calls, reads, result.stdout + result.stderr)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(message, result.stdout)

    # Break it catches: a failed or short superblock read classified by whatever bytes did arrive
    def test_a_superblock_sector_not_read_whole_ends_the_start(self):
        for magic in (0, 1):
            for count in (0, 1082, HEAD - 1):
                with self.subTest(magic=magic, count=count):
                    self.refused(["read sector"], "short read", MAGIC=magic, SECTOR_BYTES=count)
            for count in (0, HEAD):
                with self.subTest(magic=magic, failed_after=count):
                    self.refused(["read sector"], "read error", MAGIC=magic, SECTOR_BYTES=count, SECTOR_STATUS=1)

    # Break it catches: the zeros of a short or failed scan taken for an empty area, which is then formatted
    def test_an_area_not_read_whole_is_not_formatted(self):
        reads = ["read sector", "read area"]
        for count in (0, SECTOR, AREA - 1):
            with self.subTest(count=count):
                self.refused(reads, "short read", AREA_BYTES=count)
        for count in (0, AREA):
            with self.subTest(failed_after=count):
                self.refused(reads, "read error", AREA_BYTES=count, AREA_STATUS=1)

    def test_an_existing_filesystem_is_checked_and_mounted_without_a_scan(self):
        result, calls = self.run_mount(MAGIC=1)
        self.assertEqual(calls, ["read sector", *ADMITTED])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    # The whole first format, with its cuts, is in test_data_first_format.py
    def test_a_whole_zero_area_goes_to_the_format(self):
        result, calls = self.run_mount()
        self.assertEqual(calls, ["read sector", "read area", "format"])
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("making the filesystem failed, nothing written", result.stdout)

    def test_foreign_data_is_left_alone(self):
        self.refused(["read sector", "read area"], "neither ext2 nor empty (1 non-zero bytes)", FOREIGN=1)

    # Break it catches: a failed scan counts no foreign byte, and the zero count of nothing is taken for an empty area
    def test_a_failed_scan_of_foreign_data_is_not_formatted(self):
        self.refused(["read sector", "read area"], "scan error", FOREIGN=1, TR_FAIL=1)


if __name__ == "__main__":
    unittest.main()
