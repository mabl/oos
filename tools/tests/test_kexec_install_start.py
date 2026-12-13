# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""An install kernel restarts before acquisition. Fake board commands and update outcomes, no card or hardware."""
import itertools
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# The receiver accepts each permutation of a subset of the three flags, exactly once.
INSTALL_FLAGS = ("downgrade", "force", "staged")
HELPER = ROOT / "rootfs/initramfs/bin/oos-kexec-install"
INSTALL_CASES = [
    (",".join(("oos.kexec=install", *flags)), True)
    for n in range(4)
    for flags in itertools.permutations(INSTALL_FLAGS, n)
] + [(word, False) for word in (
    "", "x.oos.kexec=install", "oos.kexec=other", "oos.kexec=installation",
    "oos.kexec=install,unknown", "oos.kexec=install,force,force",
    "oos.kexec=install,staged,staged", "oos.kexec=install,downgrade,downgrade",
    "oos.kexec=install,", "oos.kexec=install,,force", "oos.kexec=staged,install",
    "oos.kexec=install oos.kexec=install,staged", "oos.kexec=other oos.kexec=install",
    "oos.kexec=install oos.kexec=", "oos.kexec=install,force=1",
)]


class KexecInstallStart(unittest.TestCase):
    def test_case_table_covers_the_receiver_flags(self):
        receiver = (ROOT / "hal/src/update/kexec.rs").read_text().split("pub fn receive(", 1)[1]
        match = receiver.split("let flag = match p {", 1)[1].split("};", 1)[0]
        self.assertEqual(set(INSTALL_FLAGS), set(re.findall(r'"([^"]+)" =>', match)))

    @staticmethod
    def install_helper(directory):
        helper = directory / "oos-kexec-install"
        helper.write_bytes(HELPER.read_bytes())
        helper.chmod(0o755)
        return helper

    def test_only_a_completed_install_requests_a_restart_before_board_startup(self):
        # Exercise the real clock guard too; later startup is represented by a fake board command.
        rcs = (ROOT / "rootfs/initramfs/etc/rcS").read_text()
        source = rcs.split("# 1)")[0]
        # step 5's oos-ui loop after the later startup, in the foreground so that its call is in order
        loop = [line for line in rcs.splitlines() if "oos-ui-loop" in line and not line.startswith("#")]
        self.assertEqual(len(loop), 1)
        source += "\n__LATER__\n" + loop[0].replace(" &)", ")") + "\n"
        for result, restart_result, setting in itertools.product((0, 1, 10), (0, 1), ("", "off", "on", "true")):
            for word, install in INSTALL_CASES:
                self.check_start(source, result, restart_result, word, setting, install)
        # A stale trial marker must not set the MHO's channel and depth limits aside.
        for result, stale in itertools.product((0, 1), (False, True)):
            self.check_start(source, result, 0, "", "", False, board="mho", stale=stale)

    def check_start(self, source, result, restart_result, word, setting, install, board="dho", stale=False):
        with self.subTest(result=result, restart=restart_result, word=word, setting=setting, board=board, stale=stale), \
                tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            (d / "bin").mkdir()
            self.install_helper(d / "bin")
            (d / "tmp").mkdir()
            (d / "oos").mkdir()
            (d / "cmdline").write_text(f"console=ttyS2 {word} quiet\n")
            limits = d / "oos/limits.conf"
            contents = "adc.clock_hz = 1300000000\nchannels = 2\n"
            limits.write_text(contents)
            marker = d / "oos/clock-try"
            if stale:
                marker.touch()
            calls = d / "calls"
            for name, code in (("oos-oneshot", 0), ("oos-mount-data", 0), ("oos-update", result),
                               ("oos-data-close", 0), ("reboot", restart_result), ("oos-board", 0),
                               ("oos-mount-rigol", 0), ("sync", 0), ("oos-ui", 0), ("oos-ui-loop", 0)):
                f = d / "bin" / name
                f.write_text(f'#!/bin/sh\necho "{name} $*" >> "$CALLS"\nexit {code}\n')
                f.chmod(0o755)
            setsid = d / "bin/setsid"
            setsid.write_text('#!/bin/sh\nexec "$@"\n')
            setsid.chmod(0o755)
            conf = d / "bin/oos-conf"
            conf.write_text((ROOT / "rootfs/initramfs/bin/oos-conf").read_text())
            conf.chmod(0o755)
            settings = d / "system.conf"
            settings.write_text(f"update.warm_restart = {setting}\n" if setting else "")
            # /tmp/ first: the temporary directory is under /tmp on Linux, and the paths made for the
            # programs must not be rewritten again
            script = source.replace("/tmp/", f"{d}/tmp/").replace("/bin/oos-", f"{d}/bin/oos-")
            script = script.replace("/oos/", f"{d}/oos/")
            script = script.replace("__LATER__", f'"{d}/bin/oos-board" early')
            r = subprocess.run(["sh", "-c", script], capture_output=True, text=True, timeout=30,
                               env=dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", CALLS=str(calls),
                                        OOS_PROC=str(d), OOS_CONF_FILES=str(settings),
                                        OOS_BOARD_FILE=str(ROOT / "rootfs/board" / board / "etc/oos-board")))
            self.assertEqual(r.returncode, 0, r.stderr)
            got = [line.strip() for line in calls.read_text().splitlines()]
            self.assertEqual(got[:3], ["oos-oneshot", "oos-mount-data", "oos-update boot"])
            restart = ["reboot", "reboot -f"] if restart_result else ["reboot"]
            # an install start never reaches the oos-ui loop
            trial = board == "dho"
            start = ["oos-mount-rigol", *(["sync"] if trial else []), "oos-board early", "oos-ui-loop"]
            expected = [] if result == 10 or install else start
            opted_in = result == 10 and setting == "on"
            self.assertEqual(got[3:], ["oos-data-close close", *restart] if opted_in else expected)
            self.assertEqual(marker.exists(), stale or (trial and result != 10 and not install))
            self.assertEqual(limits.read_text(), contents)
            if opted_in and restart_result:
                self.assertIn("warm restart failed", (d / "tmp/oos-update.log").read_text())

    # Break it catches: panic restart or the kicker with the key off, after a one-shot that failed (a restart could
    # start OOS again and again) or only restored the selection unverified, after the counter said no, or in an
    # install start; and a call order that changes
    def test_the_watchdog_starts_only_with_the_key_a_verified_selection_and_the_counter(self):
        rcs = (ROOT / "rootfs/initramfs/etc/rcS").read_text()
        # the kicker in the foreground, so that its call is in order
        source = rcs.split("# 1)")[0].replace("> /dev/null 2>&1 &)", "> /dev/null 2>&1)")
        self.assertIn("/bin/oos-watchdog", source)
        for key, oneshot, count, word, result in itertools.product(
                ("", "off", "on"), (0, 1, 2), (0, 1), ("", "oos.kexec=install"), (0, 10)):
            with self.subTest(key=key, oneshot=oneshot, count=count, word=word, result=result), \
                    tempfile.TemporaryDirectory() as tmp:
                d = Path(tmp)
                for sub in ("bin", "tmp", "oos", "sys/kernel"):
                    (d / sub).mkdir(parents=True)
                self.install_helper(d / "bin")
                (d / "cmdline").write_text(f"console=ttyS2 {word} quiet\n")
                calls = d / "calls"
                for name, code in (("oos-oneshot", oneshot), ("oos-mount-data", 0), ("oos-update", result),
                                   ("oos-mount-rigol", 0), ("sync", 0), ("oos-panic-count", count),
                                   ("oos-watchdog", 0)):
                    f = d / "bin" / name
                    f.write_text(f'#!/bin/sh\necho "{name} $*" >> "$CALLS"\necho "Off: counted"\nexit {code}\n')
                    f.chmod(0o755)
                setsid = d / "bin/setsid"
                setsid.write_text('#!/bin/sh\nexec "$@"\n')
                setsid.chmod(0o755)
                conf = d / "bin/oos-conf"
                conf.write_text((ROOT / "rootfs/initramfs/bin/oos-conf").read_text())
                conf.chmod(0o755)
                settings = d / "system.conf"
                settings.write_text(f"boot.watchdog = {key}\n" if key else "")
                script = source.replace("/tmp/", f"{d}/tmp/").replace("/bin/oos-", f"{d}/bin/oos-")
                script = script.replace("/oos/", f"{d}/oos/")
                r = subprocess.run(["sh", "-c", script], capture_output=True, text=True, timeout=30,
                                   env=dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", CALLS=str(calls),
                                            OOS_PROC=str(d), OOS_CONF_FILES=str(settings)))
                self.assertEqual(r.returncode, 0, r.stderr)
                got = [line.strip() for line in calls.read_text().splitlines()]
                install = result == 10 or word
                asked = key == "on" and oneshot == 0 and not install
                started = asked and count == 0
                watchdog = ["oos-panic-count"] * asked + ["oos-watchdog"] * started
                later = [] if install else ["oos-mount-rigol"]
                self.assertEqual(got, ["oos-oneshot", "oos-mount-data", "oos-update boot", *watchdog, *later])
                for name, value in (("panic", "10"), ("softlockup_panic", "1")):
                    f = d / "sys/kernel" / name
                    self.assertEqual(f.read_text() if f.exists() else None, value + "\n" if started else None)
                status = d / "tmp/oos-boot.status"
                warnings = [line.split("\t")[1:] for line in status.read_text().splitlines()
                            if line.split("\t")[1] == "warn"] if status.exists() else []
                expected = []
                if key == "on" and not install and oneshot == 2:
                    expected = [["warn", "Watchdog", "Off: the boot selection was not verified"]]
                elif key == "on" and not install and oneshot:
                    expected = [["warn", "Watchdog", "Off: the boot selection was not restored"]]
                elif asked and count:
                    expected = [["warn", "Watchdog", "Off: counted"]]
                self.assertEqual(warnings, expected)

    def test_the_install_kernel_never_loads_or_starts_acquisition(self):
        source = (ROOT / "rootfs/board/dho/bin/oos-board").read_text()
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            calls = d / "calls"
            fpgad = d / "oos-fpgad"
            fpgad.write_text('#!/bin/sh\necho "$*" >> "$CALLS"\n')
            fpgad.chmod(0o755)
            auto = d / "autoacq"
            auto.touch()
            board = d / "oos-board"
            board.write_text(source.replace("/bin/oos-fpgad", str(fpgad)).replace("/etc/oos-autoacq", str(auto))
                             .replace("/bin/oos-kexec-install", str(self.install_helper(d))))
            env = dict(os.environ, OOS_PROC=str(d), CALLS=str(calls))
            for word, install in INSTALL_CASES:
                if not install:
                    continue
                (d / "cmdline").write_text(f"console=ttyS2 {word} quiet\n")
                for command in ("early", "bring-up", "has-hardware", "ui-args"):
                    r = subprocess.run(["sh", str(board), command, "status"], env=env,
                                       capture_output=True, text=True, timeout=30)
                    self.assertEqual(r.returncode, 1 if command == "has-hardware" else 0, r.stderr)
                    self.assertEqual(r.stdout, "")
                self.assertFalse(calls.exists(), "install-only start touched acquisition")
            # Exact command-line word: a normal start and lookalikes still start the board.
            for word, install in INSTALL_CASES:
                if install:
                    continue
                (d / "cmdline").write_text(f"console=ttyS2 {word}\n")
                for command in ("early", "bring-up"):
                    r = subprocess.run(["sh", str(board), command, "status"], env=env,
                                       capture_output=True, text=True, timeout=30)
                    self.assertEqual(r.returncode, 0, r.stderr)
                self.assertTrue(calls.exists(), f"ordinary start skipped acquisition: {word!r}")
                self.assertEqual(calls.read_text().splitlines(), [
                    "fpga-boot --progress status", "cold-boot --execute --power-on --booted --progress status"])
                calls.unlink()


if __name__ == "__main__":
    unittest.main()
