# SPDX-License-Identifier: GPL-2.0-or-later
"""Exercise late card discovery and the data mount decision with synthetic media."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class CardWait(unittest.TestCase):
    def test_failed_setup_restore_blocks_the_implicit_boot_start(self):
        source = (ROOT / "rootfs/initramfs/etc/rcS").read_text()
        restore = source[source.index("# 4b)"):source.index("# 5)")]
        boot = source[source.index("# MHO owns"):source.index("\nfi", source.index("# MHO owns"))]
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "oos-ui.setup").mkdir()
            (root / "ram").mkdir()
            script = (restore + boot).replace("/tmp/", "./ram/").replace("/oos/", "./")
            script = script.replace("/bin/oos-mho-live", "./live").replace("/bin/oos-board", "true")
            script = script.replace("/bin/oos-ui", "./restore")
            # Run the stand-in synchronously: rcS normally detaches it inside a subshell.
            script = script.replace("(setsid sh -c", "(sh -c").replace("2>&1 &)", "2>&1)")
            (root / "live").write_text("#!/bin/sh\necho started\n")
            (root / "restore").write_text('#!/bin/sh\n[ "$1" = --restore-mho-setup ] && [ ! -d oos-ui.setup ]\n')
            for name in ("live", "restore"):
                (root / name).chmod(0o755)

            def run(mounted):
                subprocess.run(["sh", "-c", f"data_ready={mounted}\nst() {{ :; }}\n" + script],
                               cwd=root, check=True)

            run("yes")
            self.assertTrue((root / "ram/oos-ui.setup.failed").exists())
            self.assertFalse((root / "ram/oos-ui.setup").exists())
            self.assertFalse((root / "ram/oos-mho-live.log").exists())
            (root / "oos-ui.setup").rmdir()
            run("no")
            self.assertTrue((root / "ram/oos-ui.setup.failed").exists())
            self.assertFalse((root / "ram/oos-mho-live.log").exists())
            run("yes")
            self.assertFalse((root / "ram/oos-ui.setup.failed").exists())
            self.assertEqual((root / "ram/oos-mho-live.log").read_text(), "started\n")

    def test_both_startup_paths_wait_for_late_nodes_and_stop_when_absent(self):
        for name in ("oos-oneshot", "oos-mount-data"):
            for appears in (True, False):
                with self.subTest(name=name, appears=appears), tempfile.TemporaryDirectory() as d:
                    root = Path(d)
                    node = root / "card"
                    count = root / "count"
                    trace = root / "trace"
                    source = (ROOT / "rootfs/initramfs/bin" / name).read_text()
                    if name == "oos-mount-data":
                        # the stock card's branch; a card of our own waits in oos-part (tools/tests/test_oos_part.py)
                        source = source[:source.index('\t[ "$(cat $S/start)"')] + "fi\n"
                        source = source.replace("P=/dev/mmcblk0p1", f"P={node}").replace("[ -b $P ]", "[ -f $P ]")
                        source += '\necho ready > "$TRACE"\n'
                    board = root / "board"
                    board.touch()
                    for program, body in {
                        "sleep": 'n=$(cat "$COUNT" 2>/dev/null || echo 0); n=$((n+1)); echo "$n" > "$COUNT"; '
                                 '[ "$APPEARS" = yes ] && [ "$n" = 2 ] && touch "$OOS_DEV"; exit 0',
                        "update": 'echo ready > "$TRACE"',
                    }.items():
                        path = root / program
                        path.write_text("#!/bin/sh\n" + body + "\n")
                        path.chmod(0o700)
                    script = root / "script"
                    script.write_text(source)
                    env = dict(os.environ, PATH=str(root) + ":" + os.environ["PATH"], OOS_DEV=str(node),
                               OOS_UPDATE=str(root / "update"), OOS_LOG=str(root / "log"),
                               OOS_BOARD_FILE=str(board), COUNT=str(count), TRACE=str(trace),
                               APPEARS="yes" if appears else "no")
                    result = subprocess.run(["sh", str(script)], env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0 if appears else 1, result.stdout + result.stderr)
                    self.assertEqual(trace.exists(), appears)
                    self.assertEqual(int(count.read_text()), 2 if appears else 50)


class DataMountStartup(unittest.TestCase):
    def test_only_failed_data_mount_warns_and_boot_continues(self):
        source = (ROOT / "rootfs/initramfs/etc/rcS").read_text()
        # Run the real early boot path through the stock mount, with local files and synthetic helpers.
        source = source[:source.index("# 0d)")]
        source = source.replace("/bin/oos-", "./oos-").replace("ST=/tmp/oos-boot.status", "ST=boot.status")
        source = source.replace("> /tmp/oos-", "> oos-").replace("/proc/uptime", "uptime")
        source = source.replace("' /tmp/oos-data.log", "' oos-data.log")
        repaired = ("oos-mount-data: repaired after a cut: unattached files in /oos/lost+found, checks in"
                    " /oos/oos-data-repair.log")
        for mount_status, said in ((0, "stdout"), (1, "stdout"), (0, repaired)):
            with self.subTest(mount_status=mount_status, said=said), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                (root / "uptime").write_text("1.0 0.0\n")
                (root / "cmdline").write_text("\n")
                for name, body in {
                    "oos-oneshot": 'echo oneshot >> trace',
                    "oos-mount-data": 'echo data >> trace\necho "$SAID"\necho stderr >&2\nexit "$MOUNT_STATUS"',
                    "oos-update": 'echo "update $*" >> trace',
                    "oos-mount-rigol": 'echo rigol >> trace\necho stock',
                    "reboot": 'echo "unexpected reboot" >> trace\nexit 99',
                }.items():
                    path = root / name
                    path.write_text("#!/bin/sh\n" + body + "\n")
                    path.chmod(0o700)
                env = dict(os.environ, PATH=d + ":" + os.environ["PATH"], OOS_PROC=d, MOUNT_STATUS=str(mount_status),
                           SAID=said)
                result = subprocess.run(["sh", "-c", source], cwd=root, env=env, capture_output=True,
                                        text=True, timeout=60)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual((root / "trace").read_text().splitlines(), ["oneshot", "data", "update boot", "rigol"])
                self.assertEqual((root / "oos-data.log").read_text().splitlines(), [said, "stderr", "stock"])
                status = (root / "boot.status").read_text().splitlines()
                warnings = [line.split("\t")[1:] for line in status if line.split("\t")[1] == "warn"]
                # Break it catches: a repair after a cut that the start-up screen does not mention
                expected = [["warn", "Data storage", "Mount failed. See /tmp/oos-data.log"]] if mount_status else [
                    ["warn", "Data storage", "Repaired after a power cut. See /oos/oos-data-repair.log"]] * (
                    said == repaired)
                self.assertEqual(warnings, expected)

    @staticmethod
    def start_watchdog_step(root, key, oneshot):
        """Run rcS through the stock mount with the watchdog step; /proc is `root`, prepared by the caller."""
        source = (ROOT / "rootfs/initramfs/etc/rcS").read_text()
        source = source[:source.index("# 0d)")]
        source = source.replace("/bin/oos-", "./oos-").replace("ST=/tmp/oos-boot.status", "ST=boot.status")
        source = source.replace("> /tmp/oos-", "> oos-").replace("/proc/uptime", "uptime").replace(" &)", ")")
        (root / "uptime").write_text("1.0 0.0\n")
        (root / "cmdline").write_text("\n")
        for name, body in {
            "oos-oneshot": f'echo oneshot >> trace\nexit {oneshot}',
            "oos-mount-data": 'echo data >> trace',
            "oos-update": 'echo "update $*" >> trace',
            "oos-mount-rigol": 'echo rigol >> trace',
            "oos-conf": f'[ "$1" = boot.watchdog ] && echo "{key}"',
            "oos-panic-count": 'echo count >> trace',
            "oos-watchdog": 'echo watchdog >> trace',
            "setsid": 'exec "$@"',
        }.items():
            path = root / name
            path.write_text("#!/bin/sh\n" + body + "\n")
            path.chmod(0o700)
        env = dict(os.environ, PATH=str(root) + ":" + os.environ["PATH"], OOS_PROC=str(root))
        result = subprocess.run(["sh", "-c", source], cwd=root, env=env, capture_output=True, text=True, timeout=60)
        status = (root / "boot.status").read_text().splitlines()
        warnings = [line.split("\t")[1:] for line in status if line.split("\t")[1] == "warn"]
        return result, (root / "trace").read_text().splitlines(), warnings

    # Break it catches: a sysctl write or a kicker with the key off, after a one-shot that failed or after one whose
    # shell fallback restored the selection without verifying it, or a watchdog step that moves the mounts around it
    def test_the_watchdog_needs_the_key_and_a_verified_boot_selection(self):
        not_verified = [["warn", "Watchdog", "Off: the boot selection was not verified"]]
        not_restored = [["warn", "Watchdog", "Off: the boot selection was not restored"]]
        for key, oneshot in (("", 0), ("off", 0), ("off", 2), ("on", 1), ("on", 2), ("on", 0)):
            with self.subTest(key=key, oneshot=oneshot), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                (root / "sys/kernel").mkdir(parents=True)
                result, trace, warnings = self.start_watchdog_step(root, key, oneshot)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                on = key == "on" and oneshot == 0
                watchdog = ["count", "watchdog"] if on else []
                self.assertEqual(trace, ["oneshot", "data", "update boot", *watchdog, "rigol"])
                self.assertEqual((root / "sys/kernel/panic").exists(), on)
                self.assertEqual((root / "sys/kernel/softlockup_panic").exists(), on)
                expected = [] if key != "on" or not oneshot else not_verified if oneshot == 2 else not_restored
                self.assertEqual(warnings, expected)

    # Break it catches: an unchecked sysctl write, so the kicker starts with kernel.panic or softlockup_panic left
    # off, or kernel.panic left at 10 when the second write fails
    def test_the_kicker_stays_off_when_a_panic_setting_cannot_be_written(self):
        # A directory in place of a file refuses the write also for root; no sys/kernel stands for a missing /proc/sys.
        for case in ("no /proc/sys", "panic refused", "softlockup_panic refused"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as d:
                root = Path(d)
                kernel = root / "sys/kernel"
                if case != "no /proc/sys":
                    kernel.mkdir(parents=True)
                    (kernel / case.split()[0]).mkdir()
                result, trace, warnings = self.start_watchdog_step(root, "on", 0)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(trace, ["oneshot", "data", "update boot", "count", "rigol"])
                self.assertEqual(warnings, [["warn", "Watchdog",
                                             "Off: kernel.panic or kernel.softlockup_panic not written"]])
                self.assertNotEqual((root / "oos-watchdog.log").read_text(), "")
                if case == "softlockup_panic refused":
                    self.assertEqual((kernel / "panic").read_text(), "0\n")


class DataMount(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def run_mount(self, preen, verify=0, *, unexpected_media=False):
        source = (ROOT / "rootfs/initramfs/bin/oos-mount-data").read_text()
        source = source.replace("P=/dev/mmcblk0p1", "P=card").replace("S=/sys/class/block/mmcblk0p1", "S=sys-block")
        source = source.replace("[ -b $P ]", "[ -f $P ]").replace("/proc/mounts", "mounts")
        self.assertEqual(source.count("dd if=$P"), 2)
        source = source.replace("dd if=$P", "read_card if=$P")
        fakes = r"""
read_card() {
    printf 'read %s\n' "$*" >> trace
    case "$*" in
        'if=card bs=512 count=4') cat superblock ;;
        'if=card bs=65536 count=256') printf 'unexpected media'; head -c 16777200 /dev/zero ;;
        *) return 99 ;;
    esac
}
e2fsck() {
    printf 'check %s\n' "$*" >> trace
    case "$*" in
        '-p card'|'-fp card')
            status=$PREEN
            if [ "$PREEN" = inconsistent ]; then
                # The first preen marks the filesystem clean while an inconsistency remains.
                # A non-forced preen trusts that mark on the next start.
                if [ ! -f clean ]; then
                    : > clean
                    return 1
                fi
                [ "$1" = -p ] && return 0
                return 4
            fi
            ;;
        '-fn card') status=$VERIFY ;;
        *) return 99 ;;
    esac
    if [ "$status" = TERM ]; then sh -c 'kill -TERM "$$"'; else return "$status"; fi
}
mount() { printf 'mount %s\n' "$*" >> trace; }
mkdir() { :; }
df() { :; }
sleep() { :; }
"""
        root = self.root
        (root / "card").touch()
        (root / "mounts").touch()
        (root / "board").write_text("OOS_OOSDATA_LBA=123456\nOOS_OOSDATA_SECTORS=32768\n")
        (root / "sys-block").mkdir(exist_ok=True)
        (root / "sys-block/start").write_text("123456\n")
        (root / "sys-block/size").write_text("32768\n")
        magic = b"\x00\x00" if unexpected_media else b"\x53\xef"
        (root / "superblock").write_bytes(bytes(1080) + magic + bytes(966))
        script = root / "script"
        shebang, body = source.split("\n", 1)
        script.write_text(shebang + "\n" + fakes + body)
        trace = root / "trace"
        trace.write_text("")
        env = dict(os.environ, OOS_BOARD_FILE="./board", PREEN=str(preen), VERIFY=str(verify))
        result = subprocess.run(["sh", str(script)], cwd=root, env=env, capture_output=True, text=True, timeout=60)
        calls = trace.read_text().splitlines()
        self.assertEqual(calls[0], "read if=card bs=512 count=4")
        return result, calls[1:]

    def test_clean_or_verified_repair_permits_writable_mount(self):
        for preen, checks in ((0, ["check -fp card"]), (1, ["check -fp card", "check -fn card"])):
            with self.subTest(preen=preen):
                result, calls = self.run_mount(preen)
                self.assertEqual(calls, checks + ["mount -t ext4 -o noatime card /oos"])
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_unsuccessful_or_interrupted_repair_leaves_data_unmounted(self):
        for preen in (2, 3, 4, 8, 16, 32, 128, 127, "TERM"):
            with self.subTest(preen=preen):
                result, calls = self.run_mount(preen)
                # status 4 is repaired only for the leftovers of a cut, which a read-only check must report first
                # (tools/tests/test_data_repair.py); this one reports nothing
                self.assertEqual(calls, ["check -fp card", *["check -fn card"] * (preen == 4)])
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("e2fsck -fp returned ", result.stdout)

    def test_failed_or_interrupted_verification_leaves_data_unmounted(self):
        for verify in (1, 4, "TERM"):
            with self.subTest(verify=verify):
                result, calls = self.run_mount(1, verify)
                self.assertEqual(calls, ["check -fp card", "check -fn card"])
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("e2fsck -fn returned ", result.stdout)

    def test_unexpected_media_is_left_alone(self):
        result, calls = self.run_mount(0, unexpected_media=True)
        self.assertEqual(calls, ["read if=card bs=65536 count=256"])
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("neither ext2 nor empty", result.stdout)

    def test_failed_verification_keeps_data_offline_on_next_start(self):
        first, first_calls = self.run_mount("inconsistent", 4)
        self.assertEqual(first.returncode, 1, first.stdout + first.stderr)
        self.assertIn("e2fsck -fn returned 4", first.stdout)
        self.assertTrue((self.root / "clean").is_file())
        second, second_calls = self.run_mount("inconsistent", 4)
        self.assertEqual(second.returncode, 1, second.stdout + second.stderr + repr(second_calls))
        self.assertEqual(first_calls, ["check -fp card", "check -fn card"])
        self.assertEqual(second_calls, ["check -fp card", "check -fn card"])
        self.assertIn("e2fsck -fp returned 4", second.stdout)
