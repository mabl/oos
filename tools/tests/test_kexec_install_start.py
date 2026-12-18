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
        # the exit codes of `reboot` and `reboot -f` vary only after an install, the one start that may call them (every
        # case checks the calls): the orderly restart works, only the forced one, neither
        outcomes = [(0, (0, 0)), (1, (0, 0))] + [(10, restart) for restart in ((0, 0), (1, 0), (1, 1))]
        for (result, restart), setting in itertools.product(outcomes, ("", "off", "on", "true")):
            for word, install in INSTALL_CASES:
                self.check_start(source, result, restart, word, setting, install)
        # A stale trial marker must not set the MHO's channel and depth limits aside.
        for result, stale in itertools.product((0, 1), (False, True)):
            self.check_start(source, result, (0, 0), "", "", False, board="mho", stale=stale)

    # Break it catches: another way to the status 10 that makes rcS restart, outside the install the kexec start made
    # (a start whose receiver had nothing to install, or an ordinary start, would restart again and again)
    def test_only_a_finished_kexec_install_exits_with_the_restart_status(self):
        src = (ROOT / "fpgad/src/bin/oos-update.rs").read_text()
        self.assertEqual(src.count("exit(10)"), 1)
        boot = src.split("\nfn boot(", 1)[1].split("\n}\n", 1)[0]
        arm = boot.split("Some(f) => {", 1)[1].split("None if word.is_some()", 1)[0]
        self.assertRegex(arm, r"if finish_kexec\(a, &p, f\) \{\s*std::process::exit\(10\);")
        self.assertIn(".filter(|(_, slot)| Path::new(", boot)

    # Break it catches: an install start whose close of /oos failed and whose message still says that switching off
    # is safe (a cut then may meet writes the kernel still holds)
    def test_an_install_end_whose_close_failed_says_to_wait(self):
        source = (ROOT / "rootfs/initramfs/etc/rcS").read_text().split("# 1)")[0] + "\n"
        for result, restart, word, setting, install in ((10, (0, 0), "", "off", False), (10, (1, 1), "", "", False),
                                                        (0, (0, 0), "oos.kexec=install", "", True)):
            self.check_start(source, result, restart, word, setting, install, close=1)

    def check_start(self, source, result, restart, word, setting, install, board="dho", stale=False,
                    close=0):
        with self.subTest(result=result, restart=restart, word=word, setting=setting, board=board, stale=stale,
                          close=close), \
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
                               ("oos-data-close", close), ("oos-board", 0), ("oos-mount-rigol", 0), ("sync", 0),
                               ("oos-ui", 0), ("oos-ui-loop", 0)):
                f = d / "bin" / name
                f.write_text(f'#!/bin/sh\necho "{name} $*" >> "$CALLS"\nexit {code}\n')
                f.chmod(0o755)
            f = d / "bin/reboot"
            f.write_text(f'#!/bin/sh\necho "reboot $*" >> "$CALLS"\n'
                         f'[ "$1" = -f ] && exit {restart[1]}\nexit {restart[0]}\n')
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
            script = script.replace("/oos/", f"{d}/oos/").replace("/dev/kmsg", f"{d}/kmsg")
            script = script.replace("__LATER__", f'"{d}/bin/oos-board" early')
            r = subprocess.run(["sh", "-c", script], capture_output=True, text=True, timeout=30,
                               env=dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", CALLS=str(calls),
                                        OOS_PROC=str(d), OOS_CONF_FILES=str(settings),
                                        OOS_BOARD_FILE=str(ROOT / "rootfs/board" / board / "etc/oos-board")))
            self.assertEqual(r.returncode, 0, r.stderr)
            got = [line.strip() for line in calls.read_text().splitlines()]
            self.assertEqual(got[:3], ["oos-oneshot", "oos-mount-data", "oos-update boot"])
            tried = ["reboot", "reboot -f"] if restart[0] else ["reboot"]
            restarted = restart != (1, 1)
            # an install start never reaches the oos-ui loop
            trial = board == "dho"
            start = ["oos-mount-rigol", *(["sync"] if trial else []), "oos-board early", "oos-ui-loop"]
            expected = [] if result == 10 or install else start
            # Break it catches: the default back to off (no restart without the key), `off` not honoured, a restart
            # after an install that did not finish or in an ordinary start (the start after the restart has no install
            # word: a restart there would loop)
            warm = result == 10 and setting != "off"
            # Break it catches: an install start that ends at the message to cut the power with /oos still writable
            # (a cut while the kernel holds the install's writes left the data partition for a repair)
            ends = (result == 10 and not (warm and restart != (1, 1))) or (result != 10 and install)
            closed = ["oos-data-close close"] if ends else []
            if warm:
                self.assertEqual(got[3:], ["oos-data-close close", *tried, *closed])
            else:
                self.assertEqual(got[3:], closed or expected)
            self.assertEqual(marker.exists(), stale or (trial and result != 10 and not install))
            self.assertEqual(limits.read_text(), contents)
            log = d / "tmp/oos-update.log"
            self.assertEqual("warm restart failed" in (log.read_text() if log.exists() else ""), warm and not restarted)
            # Break it catches: no line in the kernel log before the restart (a restart that hangs after rcS would leave
            # the install's "Do not power off" on the panel), or one without a restart
            kmsg = d / "kmsg"
            said = ("<5>oos: update installed, restarting into it. Still here after two minutes: switch off at the"
                    " mains, wait 30 seconds and switch on\n")
            self.assertEqual(kmsg.read_text() if kmsg.exists() else None, said if warm else None)
            # Break it catches: an install start that stops without telling the panel to power-cycle (a shell prompt
            # that looked like a hung update), the installed and the failed case mixed up, or the message after a
            # warm restart that went through, or in an ordinary start
            end = d / "tmp/oos-install.end"
            # the script's paths were moved under the temporary directory, the message's too
            told = end.read_text().replace(f"{d}/tmp/", "/tmp/").splitlines() if end.exists() else None
            power = ["OOS storage could not be closed: wait one minute before switching off." if close else
                     "OOS storage is closed: switching off now is safe.",
                     "Switch the scope off at the mains, wait 30 seconds and switch it on again:"]
            # a restart that failed (both requests refused) ends at the message, as `off` does
            if result == 10 and not (warm and restarted):
                self.assertEqual(told, [
                    "The update is installed.", *power, "the new build then starts and confirms itself about 20 seconds"
                    " after start-up; nothing else to do."])
            elif result != 10 and install:
                self.assertEqual(told, [
                    "The update did not finish (details: /tmp/oos-update.log).", *power,
                    "the build before it or stock Android starts."])
            else:
                self.assertIsNone(told)

    # Break it catches: the panel's console showing a shell prompt after an install start, the message again after
    # Enter, no wait for Enter (the shell would get the line), no shell after Enter or when the marker cannot be
    # written, another shell command than the serial console's, or a message or a wait in an ordinary start
    def test_the_panel_console_shows_the_end_of_an_install_start_until_enter(self):
        inittab = (ROOT / "rootfs/initramfs/etc/inittab").read_text().splitlines()
        self.assertIn("tty1::respawn:/bin/oos-console", inittab)
        # the serial console keeps its shell at once, for the log of a start
        shell = "/bin/cttyhack /bin/sh -l"
        self.assertIn(f"ttyS2::respawn:{shell}", inittab)
        console = ROOT / "rootfs/initramfs/bin/oos-console"
        self.assertTrue(os.access(console, os.X_OK))
        # the command every start runs on the panel is the one the tests replace: the serial console's
        self.assertEqual(re.findall(r"^exec \$\{OOS_SHELL:-([^}]*)\}$", console.read_text(), re.M), [shell])
        for message, enter, writable in itertools.product(
                (None, "", "The update is installed.\nSwitch off\n"), (True, False), (True, False)):
            if not writable and os.geteuid() == 0:
                continue  # root writes into a directory without write permission
            with self.subTest(message=message, enter=enter, writable=writable), \
                    tempfile.TemporaryDirectory() as tmp:
                d = Path(tmp)
                t = d / "tmp"
                t.mkdir()
                if message is not None:
                    (t / "oos-install.end").write_text(message)
                # the shell's stand-in shows what of the input is left for it
                stand_in = d / "shell"
                stand_in.write_text("#!/bin/sh\necho SHELL\ncat\n")
                stand_in.chmod(0o755)
                env = dict(os.environ, OOS_TMP=str(t), OOS_SHELL=str(stand_in))
                typed = "\nX\n" if enter else ""
                if not writable:
                    t.chmod(0o555)
                try:
                    for run in range(2):
                        r = subprocess.run(["sh", str(console)], input=typed, capture_output=True,
                                           text=True, timeout=30, env=env)
                        self.assertEqual(r.returncode, 0, r.stderr)
                        # the message again only while the marker cannot be written
                        shown = bool(message) and (run == 0 or not writable)
                        if shown:
                            # Enter was taken by the wait: the shell gets what was typed after it
                            self.assertEqual(r.stdout, "\033[2J\033[H\n" + message +
                                             "\n(Enter on a keyboard: a shell)\nSHELL\n" + typed[1:])
                        else:
                            self.assertEqual(r.stdout, "SHELL\n" + typed)
                        # the message only once: after Enter (or the end of input) a respawn is the shell
                        self.assertEqual((t / "oos-console.shell").exists(), bool(message) and writable)
                finally:
                    t.chmod(0o755)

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
                                   ("oos-watchdog", 0), ("oos-data-close", 0), ("reboot", 0)):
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
                # the restart after an install (the default) goes to the fakes, never to the host
                script = script.replace("/oos/", f"{d}/oos/").replace("/dev/kmsg", f"{d}/kmsg")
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
                # a finished install restarts (update.warm_restart is not set here) before the watchdog's place
                # an install that did not finish ends at the message, with /oos closed before it
                close = ["oos-data-close close"]
                restart = [*close, "reboot"] if result == 10 else close if install else []
                self.assertEqual(got, ["oos-oneshot", "oos-mount-data", "oos-update boot", *restart, *watchdog, *later])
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
