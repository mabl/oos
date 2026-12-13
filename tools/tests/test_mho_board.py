# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The MHO900 board scripts' boot gate and acquisition hand-over, tested without hardware."""
import fcntl
import os
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
BOARD = os.path.join(ROOT, "rootfs", "board", "mho", "bin", "oos-board")
LIVE = os.path.join(ROOT, "rootfs", "board", "mho", "bin", "oos-mho-live")
LOOP = os.path.join(ROOT, "rootfs", "initramfs", "bin", "oos-ui-loop")
OWN_TB = "RESULT: acquiring CH1 at 1 MOhm, DC, %d mV/div, %s, %s points, edge trigger on CH1 (own start %016x)"
OWN_AT = OWN_TB.replace("%s, %s", "200 us/div, 10k", 1)
OWN = OWN_AT.replace("%d", "50", 1)
NOT_AN_OPTION = "a word that is not --channel LIST, --scale-mv MV, --offset-mv MV, --level-mv MV, --timebase-ns NS or --depth N"
BAD_CHANNELS = "--channel takes a comma-separated list of unique channels 1 to 4 in ascending order"
# BusyBox's flock as the scripts use it, portable: `flock [-n|-u] FD` on the open file FD (inherited, so the
# shell's), `flock -s FILE PROG...` waiting for FILE's shared lock, then PROG (a file `flock-fails` beside the shim:
# exit 1 without waiting); and timeout (`timeout SECS PROG...`, 124 after SECS)
FLOCK = """
import fcntl, os, sys
a = sys.argv[1:]
if a[0] == "-s":
    if os.path.exists(os.path.join(os.path.dirname(sys.argv[0]), "flock-fails")):
        sys.exit(1)
    fcntl.flock(open(a[1]), fcntl.LOCK_SH)
    os.execvp(a[2], a[2:])
op = {"-n": fcntl.LOCK_EX | fcntl.LOCK_NB, "-u": fcntl.LOCK_UN}.get(a[0], fcntl.LOCK_EX)
try:
    fcntl.flock(int(a[-1]), op)
except OSError:
    sys.exit(1)
"""
TIMEOUT = """
import subprocess, sys
p = subprocess.Popen(sys.argv[2:], close_fds=False)
try:
    sys.exit(p.wait(float(sys.argv[1])))
except subprocess.TimeoutExpired:
    p.kill()
    p.wait()
    sys.exit(124)
"""
# pidof oos-ui: the live processes listed in the file `pids` beside it, and those listed as `=PID` whether or not
PIDOF = """
import os, sys
for line in open(os.path.join(os.path.dirname(sys.argv[0]), "pids")).read().split():
    if line.startswith("="):
        print(line[1:])
        continue
    try:
        os.kill(int(line), 0)
    except OSError:
        continue
    stat = "/proc/%s/stat" % line
    if not os.path.exists(stat) or open(stat).read().rsplit(")", 1)[1].split()[0] != "Z":
        print(line)
"""
# A stand-in for oos-ui under rcS's supervisor: it lists itself for pidof, and on SIGTERM ends as the mode in the
# file `ui.mode` beside it says. With --mho-own, "own" writes the release record (oos_hal::mho::handover::release) of
# its generation and exits 0; "status" writes it and exits 1; "kill" writes it and is killed; "nothing" exits 0
# without one (a restart after a release); "failed" exits 1; "silent" ignores the signal; "grandchild" leaves a child
# with every descriptor behind, then ends as "own".
UI = """
import os, signal, subprocess, sys, time
here = os.path.dirname(sys.argv[0])
mode = open(os.path.join(here, "ui.mode")).read().strip()
def term(*_):
    if mode == "silent":
        return
    if mode == "grandchild":
        subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"], close_fds=False)
    if "--mho-own" in sys.argv and mode in ("own", "status", "kill", "grandchild"):
        with open(os.path.join(os.environ["OOS_TEST_RUN"], "start.state"), "w") as f:
            f.write("oos-mho-start-released 2\\nboot B\\npid %d\\ngeneration %s\\n"
                    % (os.getpid(), os.environ.get("OOS_UI_GENERATION", "none")))
    if mode == "kill":
        os.kill(os.getpid(), signal.SIGKILL)
    sys.exit(1 if mode in ("status", "failed") else 0)
signal.signal(signal.SIGTERM, term)
with open(os.path.join(here, "pids"), "a") as f:
    f.write("%d\\n" % os.getpid())
while True:
    time.sleep(1)
"""
# the selection the check took without --channel (oos-fpgad's SELECTION line: the saved setup's, or CH1 alone), given
# to the start
SAVED = " --channel 1 --trigger-channel 1"


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.data, self.run_dir, self.bin, self.mho = (os.path.join(self.tmp.name, d) for d in ("oos", "tmp", "bin", "run"))
        for d in (self.data, self.run_dir, self.bin, self.mho):
            os.makedirs(d)
        py = "#!%s\n" % sys.executable
        for name, text in (("flock", FLOCK), ("timeout", TIMEOUT), ("pidof", PIDOF), ("oos-ui", UI)):
            self.write(self.bin, name, py + text, stat.S_IRWXU)
        self.write(self.bin, "pids", "")
        self.write(self.tmp.name, "boot_id", "B\n")

    def write(self, d, name, text, mode=None):
        path = os.path.join(d, name)
        with open(path, "w") as f:
            f.write(text)
        if mode:
            os.chmod(path, mode)
        return path

    def read(self, d, name):
        with open(os.path.join(d, name)) as f:
            return f.read()


class LiveAtBoot(Base):
    def live(self):
        env = dict(os.environ, OOS_DATA=self.data)
        r = subprocess.run(["sh", BOARD, "live-at-boot"], env=env, capture_output=True, text=True)
        self.assertIn(r.returncode, (0, 1), r.stderr)
        return r.returncode == 0

    def test_only_the_owners_files_start_acquisition_at_boot(self):
        self.assertFalse(self.live(), "no snapshot, no own-start file")
        self.write(self.data, "mho-own-start", "")
        self.assertTrue(self.live(), "OOS's own start")
        os.remove(os.path.join(self.data, "mho-own-start"))
        os.symlink(os.path.join(self.data, "none"), os.path.join(self.data, "mho-own-start"))
        self.assertTrue(self.live(), "a dangling own-start link: oos-mho-live refuses it with its reason")
        os.remove(os.path.join(self.data, "mho-own-start"))
        self.write(self.data, "mho-snapshot.txt", "")
        self.assertTrue(self.live(), "the snapshot's start")
        self.write(self.data, "mho-manual", "")
        self.assertFalse(self.live(), "/oos/mho-manual leaves the start to the owner")


class MhoLive(Base):
    def loop(self, mode, ui_args, generation=1, abnormal=0):
        """rcS's supervisor (oos-ui-loop) in a session of its own, on the stand-in oos-ui in MODE with UI_ARGS, until
        its first launch, with ABNORMAL exits in its ledger. A test can hold the supervisor between launches with
        pause_restart()."""
        self.write(self.bin, "ui.mode", mode)
        self.write(self.run_dir, "oos-ui.args", ui_args + "\n")
        fast = os.path.join(self.tmp.name, "loop-bin")
        os.makedirs(fast, exist_ok=True)
        # the pause before a restart waits for the gate; the stable timer's 600 s never pass
        self.write(fast, "sleep", '#!/bin/sh\n[ "$1" = 600 ] && exec flock -s "$OOS_TMP/never" true\n'
                   'exec flock -s "$OOS_TMP/restart" true\n', 0o700)
        # the exit ledger and the crash archive: none of their business here
        self.write(fast, "oos-ui-exits", "#!/bin/sh\necho %d\n" % abnormal, 0o700)
        self.write(fast, "oos-crash-save", "#!/bin/sh\nexit 0\n", 0o700)
        self.write(self.run_dir, "restart", "")
        self.write(self.run_dir, "never", "")
        never = open(os.path.join(self.run_dir, "never"))
        self.addCleanup(never.close)
        fcntl.flock(never, fcntl.LOCK_EX)
        env = dict(
            os.environ, OOS_TMP=self.run_dir, OOS_UI=os.path.join(self.bin, "oos-ui"), OOS_TEST_RUN=self.mho,
            OOS_DATA=self.data, OOS_UI_EXITS=os.path.join(fast, "oos-ui-exits"),
            OOS_CRASH_SAVE=os.path.join(fast, "oos-crash-save"),
            PATH=fast + os.pathsep + self.bin + os.pathsep + os.environ["PATH"],
        )
        p = subprocess.Popen(["sh", LOOP], env=env, start_new_session=True)
        self.addCleanup(self.stop_loop, p)
        return p, self.launched(generation)

    def pause_restart(self):
        gate = open(os.path.join(self.run_dir, "restart"))
        fcntl.flock(gate, fcntl.LOCK_EX)
        return gate

    def stop_loop(self, p):
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        p.wait()

    def launched(self, gen):
        """The supervisor's launch GEN once published and its stand-in has read its mode: (PID, ARGS)."""
        path = os.path.join(self.run_dir, "oos-ui.launch")
        for _ in range(200):
            if os.path.exists(path):
                g, pid, args = self.read(self.run_dir, "oos-ui.launch").rstrip("\n").split(" ", 2)
                if int(g) == gen and pid in self.read(self.bin, "pids").split():
                    return int(pid), args
            time.sleep(0.05)
        self.fail("no launch %d" % gen)

    def exits(self):
        path = os.path.join(self.run_dir, "oos-ui.ended")
        return self.read(self.run_dir, "oos-ui.ended").splitlines() if os.path.exists(path) else []

    def live(
        self,
        *args,
        result=OWN % 1,
        ui_args="",
        rc=0,
        ui_args_file=True,
        off="RESULT: the own start's supplies: off",
        off_rc=0,
        check="mho-start --own --check: within the first target's limits",
        check_rc=0,
        selection="1 1",
        boot_allowed=True,
        fail_publish=None,
        bare=False,
    ):
        # These tests exercise the own start, unless a snapshot, boot or off is requested explicitly (or ARGS as given).
        if not bare and (not args or args[0] in ("--scale-mv", "--offset-mv", "--level-mv", "--timebase-ns", "--depth")):
            args = ("--own", *args)
        log = os.path.join(self.tmp.name, "fpgad.log")
        fpgad = self.write(
            self.bin,
            "oos-fpgad",
            '#!/bin/sh\necho "$*" >> %s\ncase "$*" in *--power-off*) printf "%%s\\n" "%s"; exit %d;; esac\n'
            # the selection the check takes, as oos-fpgad prints it: the list given and its first input, else the
            # saved setup's (SELECTION)
            'case "$*" in *--check*)\n'
            '  a=" $* "; case $a in *" --channel "*) l=${a#*--channel }; l=${l%%%% *}; echo "SELECTION: $l ${l%%%%,*}";;\n'
            '  *) [ -z "%s" ] || echo "SELECTION: %s";; esac\n'
            '  printf "%%s\\n" "%s"; exit %d;; esac\n'
            'echo "---- power"\nprintf "%%s\\n" "%s"\nexit %d\n'
            % (
                log, off.replace('"', '\\"'), off_rc, selection, selection, check.replace('"', '\\"'), check_rc,
                result.replace('"', '\\"'), rc,
            ),
            stat.S_IRWXU,
        )
        board_log = os.path.join(self.tmp.name, "board.log")
        board = self.write(
            self.bin,
            "oos-board",
            '#!/bin/sh\necho "$*" >> %s\n[ "$1" = ui-args ] && exit 0\nexit %d\n' % (board_log, not boot_allowed),
            stat.S_IRWXU,
        )
        if fail_publish == "result":
            os.mkdir(os.path.join(self.run_dir, "oos-mho-start.result.new"))
        elif fail_publish == "stop":
            # oos-ui is stopped (oos-update's or a deploy's stop) while the start runs
            with open(fpgad) as f:
                script = f.read()
            before = 'echo "---- power"'
            script = script.replace(before, ': > "$OOS_TMP/oos-ui.off"\n' + before)
            self.write(self.bin, "oos-fpgad", script, stat.S_IRWXU)
        elif fail_publish == "args":
            # Replace rcS's arguments only after the start succeeds.
            with open(fpgad) as f:
                script = f.read()
            before = 'echo "---- power"'
            script = script.replace(before, 'rm -f "$OOS_TMP/oos-ui.args"; mkdir "$OOS_TMP/oos-ui.args"\n' + before)
            self.write(self.bin, "oos-fpgad", script, stat.S_IRWXU)
        self.write(self.bin, "killall", "#!/bin/sh\ntouch %s\n" % os.path.join(self.tmp.name, "killall"), 0o700)
        self.write(self.bin, "sleep", "#!/bin/sh\ntouch %s\n" % os.path.join(self.tmp.name, "slept"), 0o700)
        if ui_args_file and ui_args is not None:
            self.write(self.run_dir, "oos-ui.args", ui_args + "\n")
        env = dict(
            os.environ,
            OOS_DATA=self.data,
            OOS_TMP=self.run_dir,
            OOS_FPGAD=fpgad,
            OOS_BOARD_BIN=board,
            OOS_RUN=self.mho,
            OOS_BOOT_ID=os.path.join(self.tmp.name, "boot_id"),
            OOS_RELEASE_WAIT="2",
            PATH=self.bin + os.pathsep + os.environ["PATH"],
        )
        r = subprocess.run(["sh", LIVE, *args], env=env, capture_output=True, text=True, timeout=60)
        for name in ("slept", "killall"):
            self.assertFalse(os.path.exists(os.path.join(self.tmp.name, name)), "no fixed wait, no killall")
        calls = []
        if os.path.exists(log):
            with open(log) as f:
                calls = f.read().splitlines()
            os.remove(log)
        self.board_calls = []
        if os.path.exists(board_log):
            with open(board_log) as f:
                self.board_calls = f.read().splitlines()
            os.remove(board_log)
        return r, calls

    def assert_refused_untouched(self, *args, ui_args="--hw"):
        """ARGS refused with the usage, before the board script, the screen's arguments, System info or oos-fpgad."""
        for d, name in ((self.run_dir, "oos-mho-start.result"), (self.data, "mho-start.txt")):
            if os.path.exists(os.path.join(d, name)):
                os.remove(os.path.join(d, name))
        r, calls = self.live(*args, ui_args=ui_args)
        self.assertEqual((r.returncode, calls, self.board_calls), (2, [], []), args)
        self.assertIn("usage", r.stderr, args)
        self.assertNotIn("oos-ui restarts", r.stdout, args)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), ui_args + "\n", args)
        self.assertFalse(os.path.exists(os.path.join(self.run_dir, "oos-mho-start.result")), args)
        self.assertFalse(os.path.exists(os.path.join(self.data, "mho-start.txt")), args)

    def test_the_own_start_and_the_screen_on_the_board_after_it(self):
        r, calls = self.live()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(calls, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes"])
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")
        self.assertEqual(self.read(self.run_dir, "oos-mho-start.result"), OWN % 1 + "\n")
        self.assertIn("---- power", self.read(self.data, "mho-start.txt"))

    def test_own_channel_must_match_the_result(self):
        for ch in range(1, 5):
            with self.subTest(ch=ch):
                result = (OWN % 1).replace("CH1", "CH%d" % ch)
                cmd = "mho-start --own --channel %d" % ch
                r, calls = self.live("--own", "--channel", str(ch), result=result)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertEqual(calls, [cmd + " --check", cmd + " --yes"])
        r, calls = self.live("--own", "--channel", "4")
        self.assertEqual(r.returncode, 1)
        self.assertEqual(calls[-1], "mho-start --own --power-off --yes")
        for value in ("0", "5", "1+4", "4,1", "1,1", "1,2,2", "1,,4", "1,4,", "+1", "01", "04", " 1", "1 ", ""):
            r, calls = self.live("--own", "--channel", value, ui_args="--hw --mho-own")
            self.assertEqual((r.returncode, calls, self.board_calls), (2, [], []), repr(value))
            self.assertIn(BAD_CHANNELS, r.stderr, repr(value))
            self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n", "the screen stays on the board")

    def test_pair_start_hands_over_only_a_pair_result(self):
        pair = (OWN % 1).replace("acquiring CH1", "acquiring CH1+CH4").replace(
            "points, edge trigger on CH1", "points/channel, edge trigger on CH1"
        )
        command = "mho-start --own --channel 1,4"
        r, calls = self.live("--own", "--channel", "1,4", result=pair)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(calls, [command + " --check", command + " --yes"])
        self.assertEqual(self.read(self.run_dir, "oos-mho-start.result"), pair + "\n")
        for wrong in (OWN % 1, pair.replace("on CH1", "on CH4")):
            r, calls = self.live("--own", "--channel", "1,4", result=wrong)
            self.assertEqual(r.returncode, 1)
            self.assertEqual(calls, [command + " --check", command + " --yes", "mho-start --own --power-off --yes"])

    def test_pair_refusal_after_releasing_the_prior_ui_switches_the_supplies_off(self):
        self.loop("own", "--hw --mho-own")
        r, calls = self.live(
            "--own", "--channel", "1,4", rc=2, result="RESULT: refused: CH4's calibration is outside its limits",
            ui_args=None,
        )
        self.assertEqual(r.returncode, 1)
        self.assertEqual(calls, [
            "mho-start --own --channel 1,4 --check", "mho-start --own --channel 1,4 --yes",
            "mho-start --own --power-off --yes",
        ])
        self.assertNotEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")

    def test_grouped_start_matches_all_inputs_and_the_first_input_is_master(self):
        for channels in ("1,2", "1,3", "2,3", "2,4", "3,4", "1,2,3", "1,2,4", "1,3,4", "2,3,4", "1,2,3,4"):
            first = channels[0]
            group = "+".join("CH" + ch for ch in channels.split(","))
            expected = (OWN % 1).replace("acquiring CH1", f"acquiring {group}").replace(
                "points, edge trigger on CH1", f"points/channel, edge trigger on CH{first}"
            )
            cmd = f"mho-start --own --channel {channels}"
            with self.subTest(channels=channels):
                result, calls = self.live("--own", "--channel", channels, result=expected)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(calls, [cmd + " --check", cmd + " --yes"])
                wrong, calls = self.live("--own", "--channel", channels, result=expected.replace(group, "CH1+CH4"))
                self.assertEqual(wrong.returncode, 1)
                self.assertEqual(calls[-1], "mho-start --own --power-off --yes")

    def test_a_channel_after_an_equals_sign_is_refused_not_defaulted(self):
        for args in (["--channel=2"], ["--channel=4"], ["--scale-mv", "100", "--channel=1"], ["--channel"]):
            r, calls = self.live("--own", *args, ui_args="--hw --mho-own")
            self.assertEqual((r.returncode, calls, self.board_calls), (2, [], []), args)
            self.assertIn("usage", r.stderr, args)
            self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n", args)
        path = os.path.join(self.data, "mho-own-start")
        for text, why in [
            ("--channel=2\n", NOT_AN_OPTION),
            ("--channel 01\n", BAD_CHANNELS),
            ("--channel +1\n", BAD_CHANNELS),
        ]:
            self.write(self.data, "mho-own-start", text)
            r, calls = self.live("--boot")
            self.assertEqual((r.returncode, calls), (2, []), text)
            self.assertEqual(self.board_calls, ["live-at-boot"], "the gate only: no ui-args, no start")
            self.assertEqual(
                self.read(self.run_dir, "oos-mho-start.result"),
                "RESULT: refused: %s: %s; nothing switched on\n" % (path, why),
            )
        self.write(self.data, "mho-own-start", "--channel 2\n")
        r, calls = self.live("--boot", result=(OWN % 1).replace("CH1", "CH2"))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(calls, ["mho-start --own --channel 2 --check", "mho-start --own --channel 2 --yes"])

    def test_the_snapshot_start_and_off_refuse_a_trailing_word_before_touching_anything(self):
        snap = self.write(self.data, "mho-snapshot.txt", "")
        for args in [
            ("off", "--channel", "2"),
            ("off", "now"),
            ("off", ""),
            (snap, "--channel", "2"),
            (snap, "--yes"),
            (snap, snap),
            ("--no-bringup", snap, "--channel", "2"),
            ("--no-bringup", snap, "--own"),
            ("--no-bringup", "--channel", "2"),
            ("--no-bringup", "--channel=2"),
            ("--no-bringup", "--no-bringup"),
            ("--channel", "2"),
            ("--channel=2", snap),
        ]:
            self.assert_refused_untouched(*args)

    def test_the_snapshot_start_and_off_keep_their_defaults(self):
        snap = self.write(self.data, "mho-snapshot.txt", "")
        measures = "RESULT: IT MEASURES: the probe compensation signal on CH1"
        for args, call in [
            ((), "mho-start --snapshot %s --yes" % snap),
            (("--no-bringup",), "mho-start --snapshot %s --yes --no-bringup" % snap),
            (("--no-bringup", snap), "mho-start --snapshot %s --yes --no-bringup" % snap),
        ]:
            r, calls = self.live(*args, result=measures, bare=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(calls, [call], args)
            self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw\n", args)
        r, calls = self.live("off")
        self.assertEqual((r.returncode, calls, self.board_calls), (0, [], ["ui-args"]))
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n")
        # rcS has not launched oos-ui on the board yet: nothing changed, the reason given
        r, calls = self.live("off", ui_args="--hw --mho-own")
        self.assertEqual((r.returncode, calls, self.board_calls), (1, [], []))
        self.assertIn("rcS is about to launch oos-ui on the board (--hw --mho-own): try again once it runs", r.stderr)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")

    def test_only_the_exact_result_of_a_start_that_exited_0_hands_the_board_over(self):
        for kw in [
            {"rc": 1},
            {"result": "RESULT: acquiring CH4 (own start 0000000000000001)"},
            {"result": "RESULT: IT MEASURES: the probe compensation signal on CH1"},
            {"result": OWN_AT % (100, 1)},
            {"result": OWN_AT % (12345, 1)},
        ]:
            r, _ = self.live(**kw)
            self.assertEqual(r.returncode, 1, kw)
            self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n", kw)

    def test_a_start_that_died_is_followed_by_the_supplies_off(self):
        r, calls = self.live(result="---- clock", rc=134)
        self.assertEqual(r.returncode, 1)
        self.assertEqual(calls, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes", "mho-start --own --power-off --yes"])
        result = self.read(self.run_dir, "oos-mho-start.result")
        self.assertEqual(result, "RESULT: the own start ended without a result (exit 134); the own start's supplies: off\n")
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n")

    def test_a_failed_switch_off_after_a_start_that_died_is_named(self):
        # the second supply's write failed: fpgad's power-off exits 1 with the partial switch in its RESULT line
        why = (
            "the own start's supplies: switching the supplies off failed (adc_power: write failed): afe_power off, "
            "adc_power not: a supply did not switch after another had switched: power the whole unit off now"
        )
        r, calls = self.live(result="---- clock", rc=134, off="RESULT: " + why, off_rc=1)
        self.assertEqual(r.returncode, 1)
        self.assertEqual(calls, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes", "mho-start --own --power-off --yes"])
        self.assertIn("switching the supplies off failed (exit 1)", r.stderr)
        result = self.read(self.run_dir, "oos-mho-start.result")
        self.assertEqual(
            result,
            "RESULT: the own start ended without a result (exit 134); its supplies' switch-off failed (exit 1): %s\n"
            % why,
        )
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n")
        # a switch-off that died too, or exited 0 without a word, is no switch-off either
        for off, off_rc in [("", 139), ("", 0)]:
            r, _ = self.live(result="---- clock", rc=134, off=off, off_rc=off_rc)
            self.assertEqual(r.returncode, 1)
            self.assertEqual(
                self.read(self.run_dir, "oos-mho-start.result"),
                "RESULT: the own start ended without a result (exit 134); its supplies' switch-off failed (exit %d): "
                "it gave no result: power the unit off before anything else\n" % off_rc,
            )

    def test_successful_start_with_failed_publication_switches_supplies_off(self):
        for failure in ("result", "args"):
            r, calls = self.live(fail_publish=failure)
            self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
            self.assertEqual(calls, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes", "mho-start --own --power-off --yes"])
            if failure == "result":
                os.rmdir(os.path.join(self.run_dir, "oos-mho-start.result.new"))
            else:
                self.assertIn("supplies: off", self.read(self.run_dir, "oos-mho-start.result"))

    def test_the_own_start_runs_the_images_oos_fpgad(self):
        os.makedirs(os.path.join(self.data, "bin"))
        marker = os.path.join(self.tmp.name, "bench-fpgad-ran")
        self.write(os.path.join(self.data, "bin"), "oos-fpgad", "#!/bin/sh\ntouch %s\n" % marker, stat.S_IRWXU)
        self.write(self.run_dir, "oos-ui.args", "\n")
        self.write(self.bin, "sleep", "#!/bin/sh\nexit 0\n", stat.S_IRWXU)
        board = self.write(self.bin, "oos-board", "#!/bin/sh\nexit 0\n", stat.S_IRWXU)
        env = dict(
            os.environ,
            OOS_DATA=self.data,
            OOS_TMP=self.run_dir,
            OOS_BOARD_BIN=board,
            PATH=self.bin + os.pathsep + os.environ["PATH"],
        )
        env.pop("OOS_FPGAD", None)
        r = subprocess.run(["sh", LIVE, "--own"], env=env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertIn("/bin/oos-fpgad", r.stderr, "the image's runs the check")
        self.assertFalse(os.path.exists(marker), "the bench's /oos/bin/oos-fpgad is not run by the own start")

    def test_the_starts_warnings_go_to_system_info_with_its_result(self):
        warn = "WARNING: ADC 1 data line(s) 7 (8 taps) hold the reference's level over fewer than 9 taps"
        r, _ = self.live(result=warn + "\n" + OWN % 2)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.read(self.run_dir, "oos-mho-start.result"), warn + "\n" + OWN % 2 + "\n")
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")

    def test_a_failed_start_leaves_the_demo_and_its_reason(self):
        why = "RESULT: the own start stopped at fpga-zone: no thermal zone fpga-thermal; the supplies are off"
        r, _ = self.live(result=why, rc=1)
        self.assertEqual(r.returncode, 1)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n", "the demo stays")
        self.assertEqual(self.read(self.run_dir, "oos-mho-start.result"), why + "\n")

    def test_a_screen_on_the_board_lets_go_first(self):
        _, (pid, _) = self.loop("own", "--hw --mho-own")
        with self.pause_restart():
            r, calls = self.live(ui_args=None)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("oos-ui launch 1 (pid %d) ended with status 0; launch 1 (pid %d) released the board in order" % (pid, pid), r.stdout)
        self.assertEqual(calls, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes"])
        self.assertEqual(self.exits()[0], "1 %d 0" % pid)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")
        self.assertEqual(self.launched(2)[1], "--hw --mho-own")

    def test_the_snapshots_screen_ends_before_a_start(self):
        snap = self.write(self.data, "mho-snapshot.txt", "")
        measures = "RESULT: IT MEASURES: the probe compensation signal on CH1"
        _, (pid, _) = self.loop("demo", "--hw")
        self.write(self.bin, "ui.mode", "silent")  # the launches after the first
        with self.pause_restart():
            r, calls = self.live(result=measures, ui_args=None, bare=True)
        self.assertEqual((r.returncode, calls), (0, ["mho-start --snapshot %s --yes" % snap]), r.stdout + r.stderr)
        self.assertIn("oos-ui launch 1 (pid %d) ended with status 0" % pid, r.stdout)
        self.assertFalse(os.path.exists(os.path.join(self.run_dir, "oos-mho-release.unresolved")))
        # one that does not end: nothing started, and no release to confirm
        pid, args = self.launched(2)
        self.assertEqual(args, "--hw", "the snapshot's screen next")
        r, calls = self.live(result=measures, ui_args=None, bare=True)
        self.assertEqual((r.returncode, calls), (1, []))
        self.assertIn("oos-ui (pid %d) did not end within 2 s; nothing started" % pid, r.stderr)
        self.assertFalse(os.path.exists(os.path.join(self.run_dir, "oos-mho-release.unresolved")))

    def unresolved(self):
        return self.read(self.run_dir, "oos-mho-release.unresolved").strip()

    def assert_sticky(self, why):
        """After a release that was not confirmed, off, the own start, the snapshot's and the one at boot refuse, with
        the reason and nothing changed, until the unit starts again (the marker in RAM)."""
        self.assertEqual(self.unresolved(), why)
        snap = self.write(self.data, "mho-snapshot.txt", "")
        self.write(self.data, "mho-own-start", "")
        args = self.read(self.run_dir, "oos-ui.args")
        for command in (("off",), ("--own",), (snap,), ("--boot",)):
            r, calls = self.live(*command, ui_args=None, bare=True)
            self.assertEqual((r.returncode, calls, self.board_calls), (1, [], []), command)
            self.assertIn("an earlier release of the own acquisition is not confirmed (%s)" % why, r.stderr)
            self.assertEqual(self.read(self.run_dir, "oos-ui.args"), args, command)
        os.remove(os.path.join(self.data, "mho-snapshot.txt"))
        os.remove(os.path.join(self.data, "mho-own-start"))

    # Break it catches: off or a start that goes on before the own screen's release is confirmed by rcS's supervisor,
    # or on an outcome that is no release: a status other than 0 after a valid record, a record and then a kill, a
    # failure, no end, a failed wait, a restart that took nothing standing in for a release (the record of its own
    # process ID in another launch); a failure forgotten by the next off or start; a supervisor's lock that oos-ui
    # passed on (G-ACQ-63).
    def test_the_own_screen_must_leave_a_confirmed_release(self):
        _, (pid, _) = self.loop("own", "--hw --mho-own")
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (0, []), r.stderr)
        self.assertIn("launch 1 (pid %d) released the board in order and exited with status 0" % pid, r.stdout)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n")
        demo, _ = self.launched(2)
        with self.pause_restart():
            r, calls = self.live("off", ui_args=None)
            self.assertEqual((r.returncode, calls), (0, []), "the demo: restarted as before")
            self.assertIn("oos-ui restarts in a few seconds", r.stdout)
            # a restart after a release (as after a quit) takes nothing: the release of launch 1 still holds
            self.write(self.bin, "ui.mode", "nothing")
            self.write(self.run_dir, "oos-ui.args", "--hw --mho-own\n")
        os.kill(self.launched(3)[0], signal.SIGTERM)
        pid4, _ = self.launched(4)
        with self.pause_restart():
            r, calls = self.live("off", ui_args=None)
            self.assertEqual((r.returncode, calls), (0, []), r.stderr)
            self.assertIn("launch 4 (pid %d) ended with status 0; launch 1 (pid %d) released" % (pid4, pid), r.stdout)
            # the same restart with a record of its own process ID in a launch that did not release: never confirmed
            self.write(self.run_dir, "oos-ui.args", "--hw --mho-own\n")
        os.kill(self.launched(5)[0], signal.SIGTERM)
        pid6, _ = self.launched(6)
        self.write(self.mho, "start.state", "oos-mho-start-released 2\nboot B\npid %d\ngeneration 1\n" % pid6)
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (1, []))
        self.assert_sticky("rcS's supervisor has no exit status of launch 1 (pid %d), which the release record names" % pid6)

    def test_a_failed_restart_cannot_report_an_earlier_release_as_success(self):
        self.write(self.run_dir, "oos-ui.ended", "1 123 0\n")
        self.write(self.run_dir, "oos-ui.launch", "1 123 --hw --mho-own\n")
        self.write(self.mho, "start.state", "oos-mho-start-released 2\nboot B\npid 123\ngeneration 1\n")
        _, (pid, _) = self.loop("failed", "--hw --mho-own", generation=2)
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (1, []), r.stderr)
        self.assert_sticky("oos-ui launch 2 (pid %d) exited with status 1 after an earlier release" % pid)

    def test_unconfirmed_releases(self):
        for mode, why in [
            ("status", "launch 1 (pid {pid}), which the release record names, exited with status 1"),
            ("kill", "launch 1 (pid {pid}), which the release record names, exited with status 137"),
            ("failed", "the hand-over is not the record of a release"),
            ("silent", "oos-ui (pid {pid}) did not end within 2 s"),
            ("own-wait", "oos-ui (pid {pid}) did not end within 2 s"),
        ]:
            with self.subTest(mode=mode):
                self.setUp()
                if mode == "own-wait":
                    # the supervisor saw it end, but the wait for that failed
                    self.write(self.bin, "flock-fails", "")
                p, (pid, _) = self.loop("own" if mode == "own-wait" else mode, "--hw --mho-own")
                r, calls = self.live("--own", ui_args=None)
                self.assertEqual((r.returncode, calls), (1, ["mho-start --own --check"]), r.stderr)
                why = why.format(pid=pid)
                self.assertIn(why + "; nothing started", r.stderr)
                self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n", "the demo's arguments")
                if mode == "own-wait":
                    os.remove(os.path.join(self.bin, "flock-fails"))
                self.assert_sticky(why)
                self.stop_loop(p)

    def test_who_runs_must_be_known_before_anything_changes(self):
        # an oos-ui the supervisor did not launch (another program's), a supervisor that holds its launch lock (a
        # launch between reading the arguments and publishing it), a process that cannot be signalled
        _, (pid, _) = self.loop("own", "--hw --mho-own")
        stranger = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        self.addCleanup(stranger.wait)
        self.addCleanup(stranger.kill)
        with open(os.path.join(self.bin, "pids"), "a") as f:
            f.write("%d\n" % stranger.pid)
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (1, []))
        self.assertIn("an oos-ui (pid %d) runs that is not rcS's running launch: its state is unknown" % stranger.pid, r.stderr)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")
        stranger.kill()
        stranger.wait()
        with open(os.path.join(self.run_dir, "oos-ui.launch.lock"), "a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (1, []))
        self.assertIn("did not let go of its launch lock within 2 s", r.stderr)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")
        self.assertFalse(os.path.exists(os.path.join(self.run_dir, "oos-mho-release.unresolved")))
        self.assertEqual(self.exits(), [], "still running")
        # nothing was changed or left behind: a retry once the state is known releases in order
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (0, []), r.stderr)
        self.assertIn("launch 1 (pid %d) released the board in order" % pid, r.stdout)

    def test_records_that_are_not_files_are_unknown(self):
        os.symlink(os.path.join(self.tmp.name, "elsewhere"), os.path.join(self.run_dir, "oos-ui.launch"))
        r, calls = self.live("off", ui_args="")
        self.assertEqual((r.returncode, calls, self.board_calls), (1, [], []))
        self.assertIn("rcS's record of the oos-ui launch cannot be read", r.stderr)
        for name in ("oos-ui.launch", "oos-ui.args"):
            os.remove(os.path.join(self.run_dir, name))
        os.mkdir(os.path.join(self.run_dir, "oos-ui.args"))
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls, self.board_calls), (1, [], []))
        self.assertIn("rcS's arguments of oos-ui cannot be read", r.stderr)
        self.assertFalse(os.path.exists(os.path.join(self.run_dir, "oos-mho-release.unresolved")))

    def test_a_signal_that_cannot_be_sent_is_no_release(self):
        self.write(self.run_dir, "oos-ui.launch", "1 4194305 --hw --mho-own\n")
        self.write(self.bin, "pids", "=4194305\n")
        r, calls = self.live("off", ui_args="--hw --mho-own")
        self.assertEqual((r.returncode, calls), (1, []))
        self.assert_sticky("oos-ui (pid 4194305) cannot be asked to end")

    def test_the_supervisor_passes_no_lock_on(self):
        # oos-ui leaves a child behind and the supervisor is gone: neither lock stays held, so the wait ends at once
        p, (pid, _) = self.loop("grandchild", "--hw --mho-own")
        os.kill(p.pid, signal.SIGKILL)
        p.wait()
        t = time.monotonic()
        r, calls = self.live("off", ui_args=None)
        self.assertLess(time.monotonic() - t, 1.5, r.stderr)
        self.assertEqual((r.returncode, calls), (1, []))
        self.assert_sticky("rcS's supervisor has no exit status of oos-ui launch 1 (pid %d)" % pid)

    def test_the_release_is_confirmed_beside_the_exit_ledger_and_with_safe_settings(self):
        # without a writable /oos the exit ledger is /tmp/oos-ui.exits; after three abnormal exits oos-ui starts --safe
        ledger = "exit B 100 1\n" * 3
        self.write(self.run_dir, "oos-ui.exits", ledger)
        _, (pid, args) = self.loop("own", "--hw --mho-own", abnormal=3)
        self.assertEqual(args, "--hw --mho-own --safe")
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (0, []), r.stderr)
        self.assertIn("launch 1 (pid %d) released the board in order and exited with status 0" % pid, r.stdout)
        self.assertEqual(self.exits(), ["1 %d 0" % pid])
        self.assertEqual(self.read(self.run_dir, "oos-ui.exits"), ledger, "the ledger is not the launches' ends")
        self.assertFalse(os.path.exists(os.path.join(self.run_dir, "oos-mho-release.unresolved")))

    def test_a_line_in_the_exit_ledger_is_no_end_of_a_launch(self):
        _, (pid, _) = self.loop("kill", "--hw --mho-own")
        self.write(self.run_dir, "oos-ui.exits", "1 %d 0\n" % pid)
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (1, []))
        self.assert_sticky("launch 1 (pid %d), which the release record names, exited with status 137" % pid)

    def test_a_start_by_hand_refuses_while_oos_ui_is_stopped(self):
        # /tmp/oos-ui.off: rcS's supervisor launches nothing, so no screen would take the board
        snap = self.write(self.data, "mho-snapshot.txt", "")
        self.write(self.run_dir, "oos-ui.off", "")
        for command in (("--own",), ("--own", "--channel", "4"), (snap,), ("--no-bringup", snap)):
            r, calls = self.live(*command, ui_args="", bare=True)
            self.assertEqual((r.returncode, calls, self.board_calls), (1, [], []), command)
            self.assertIn("oos-ui is stopped (%s/oos-ui.off): no screen would take the board; nothing started"
                          % self.run_dir, r.stderr)
            self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n", command)
        # the start at boot runs as before
        self.write(self.data, "mho-own-start", "")
        r, calls = self.live("--boot", ui_args="")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(calls, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes"])
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")

    def test_a_stop_during_a_start_by_hand_keeps_the_board_from_the_screen(self):
        r, calls = self.live(fail_publish="stop", ui_args="")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertEqual(calls, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes",
                                 "mho-start --own --power-off --yes"])
        self.assertIn("oos-ui is stopped (%s/oos-ui.off): no screen would take the board" % self.run_dir, r.stderr)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n", "the demo's arguments stay")
        self.assertIn("could not hand the board to oos-ui", self.read(self.run_dir, "oos-mho-start.result"))
        os.remove(os.path.join(self.run_dir, "oos-ui.off"))
        snap = self.write(self.data, "mho-snapshot.txt", "")
        measures = "RESULT: IT MEASURES: the probe compensation signal on CH1"
        r, calls = self.live(snap, result=measures, fail_publish="stop", ui_args="")
        self.assertEqual((r.returncode, calls), (1, ["mho-start --snapshot %s --yes" % snap]), r.stdout + r.stderr)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n")

    def test_the_boot_start_hands_the_screen_over_through_the_supervisor(self):
        self.write(self.data, "mho-own-start", "")
        _, (demo, _) = self.loop("demo", "")
        r, calls = self.live("--boot", ui_args=None)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(calls, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes"])
        self.assertEqual(self.launched(2)[1], "--hw --mho-own")
        self.assertEqual(self.exits()[0], "1 %d 0" % demo)

    def test_one_at_a_time(self):
        with open(os.path.join(self.run_dir, "oos-mho-live.lock"), "w") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            r, calls = self.live()
        self.assertEqual((r.returncode, calls), (2, []))
        self.assertIn("another oos-mho-live runs", r.stderr)

    def test_at_boot_only_after_rcs_wrote_the_screens_arguments(self):
        self.write(self.data, "mho-own-start", "")
        r, calls = self.live("--boot", ui_args_file=False)
        self.assertEqual((r.returncode, calls), (1, []))
        self.assertIn("has not prepared the UI arguments", self.read(self.run_dir, "oos-mho-start.result"))
        r, calls = self.live("--boot", boot_allowed=False)
        self.assertEqual((r.returncode, calls), (2, []))
        r, calls = self.live("--boot")
        self.assertEqual((r.returncode, calls), (0, ["mho-start --own --check", "mho-start --own" + SAVED + " --yes"]))
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n")


    def test_manual_default_and_boot_use_the_same_restored_mask_and_source(self):
        self.write(self.data, "mho-own-start", "")
        expected = (OWN % 1).replace("acquiring CH1", "acquiring CH1+CH3+CH4").replace(
            "points, edge trigger on CH1", "points/channel, edge trigger on CH4"
        )
        for option in ("--own", "--boot"):
            r, calls = self.live(option, result=expected, selection="1,3,4 4")
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(
                calls, ["mho-start --own --check", "mho-start --own --channel 1,3,4 --trigger-channel 4 --yes"]
            )
        # the record is oos-fpgad's to judge: the script never reads it
        self.write(self.run_dir, "oos-mho-selection", "2 2\n")
        r, calls = self.live("--own", result=expected, selection="1,3,4 4")
        self.assertEqual(calls[-1], "mho-start --own --channel 1,3,4 --trigger-channel 4 --yes")
        # a check that refuses the saved selection (none, stale, not of this model) or names none: nothing switched on
        why = "RESULT: refused: the saved setup's selection is not ready; use --channel LIST; nothing switched on"
        r, calls = self.live("--own", ui_args="--hw --mho-own", selection="", check=why, check_rc=2)
        self.assertEqual((r.returncode, calls), (2, ["mho-start --own --check"]))
        self.assertEqual(self.read(self.run_dir, "oos-mho-start.result"), why + "\n")
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n", "the screen stays on the board")
        for selection in ("", "1,3,4", "1,3 4", "4,1 4", "1 1 1", "5 5"):
            r, calls = self.live("--own", ui_args="--hw --mho-own", selection=selection)
            self.assertEqual((r.returncode, calls), (2, ["mho-start --own --check"]), selection)
            self.assertIn("named no input selection", self.read(self.run_dir, "oos-mho-start.result"))
            self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n", selection)

    def test_the_own_start_takes_the_offset_and_level_by_hand(self):
        r, calls = self.live("--offset-mv", "-150", "--level-mv", "150")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        own = "mho-start --own --offset-mv -150 --level-mv 150"
        self.assertEqual(calls, [own + " --check", own + SAVED + " --yes"])
        r, calls = self.live("--level-mv", "0")
        self.assertEqual(calls, ["mho-start --own --level-mv 0 --check", "mho-start --own --level-mv 0" + SAVED + " --yes"])
        r, calls = self.live("--scale-mv", "100", "--offset-mv", "-150", result=OWN_AT % (100, 1))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        own = "mho-start --own --scale-mv 100 --offset-mv -150"
        self.assertEqual(calls, [own + " --check", own + SAVED + " --yes"])
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n", "another scale's RESULT line")
        r, _ = self.live("--scale-mv", "100", result=OWN % 1)
        self.assertEqual((r.returncode, self.read(self.run_dir, "oos-ui.args")), (1, "\n"), "the RESULT of another scale")
        for args, why in [
            (["--offset-mv", "1.5"], "--offset-mv takes whole millivolts"),
            (["--offset-mv", "-"], "--offset-mv takes whole millivolts"),
            (["--offset-mv", "1-5"], "--offset-mv takes whole millivolts"),
            (["--level-mv"], "--level-mv takes whole millivolts"),
            (["--offset-mv", "-150", "--offset-mv", "0"], "--offset-mv given twice"),
            (["--scale-mv", "-50"], "--scale-mv takes whole millivolts per division"),
            (["--scale-mv", "0"], "--scale-mv takes whole millivolts per division"),
            (["--scale-mv", "050"], "--scale-mv takes whole millivolts per division"),
            (["--scale-mv", "0.5"], "--scale-mv takes whole millivolts per division"),
            (["--scale-mv"], "--scale-mv takes whole millivolts per division"),
            (["--scale-mv", "50", "--scale-mv", "100"], "--scale-mv given twice"),
            (["--offset-mv", "-150", "--yes"], NOT_AN_OPTION),
            (["--timebase-ns", "0.2"], "--timebase-ns takes whole nanoseconds per division"),
            (["--timebase-ns", "0200"], "--timebase-ns takes whole nanoseconds per division"),
            (["--timebase-ns", "-2000"], "--timebase-ns takes whole nanoseconds per division"),
            (["--timebase-ns"], "--timebase-ns takes whole nanoseconds per division"),
            (["--depth", "10k"], "--depth takes whole points"),
            (["--depth", "0"], "--depth takes whole points"),
            (["--depth", "1000", "--depth", "1000"], "--depth given twice"),
        ]:
            r, calls = self.live(*args)
            self.assertEqual((r.returncode, calls), (2, []), args)
            self.assertIn(why, r.stderr, args)

    def test_the_own_start_takes_the_time_base_and_depth(self):
        for args, tb, depth in [
            (["--timebase-ns", "2000", "--depth", "10000"], "2 us/div", "10k"),
            (["--timebase-ns", "200", "--depth", "1000"], "200 ns/div", "1k"),
            (["--timebase-ns", "20000000", "--depth", "1000000"], "20 ms/div", "1M"),
            (["--depth", "100000"], "200 us/div", "100k"),
            (["--timebase-ns", "1000000000"], "1 s/div", "10k"),
        ]:
            r, calls = self.live(*args, result=OWN_TB % (50, tb, depth, 1))
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            own = "mho-start --own " + " ".join(args)
            self.assertEqual(calls, [own + " --check", own + SAVED + " --yes"])
            self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n", args)
        # a start that handed the board over at another setting: no screen takes it, its supplies off
        for args, other in [
            (["--timebase-ns", "2000"], OWN % 1),
            (["--depth", "1000"], OWN_TB % (50, "200 us/div", "10k", 1)),
        ]:
            r, calls = self.live(*args, result=other)
            self.assertEqual((r.returncode, self.read(self.run_dir, "oos-ui.args")), (1, "\n"), args)
            self.assertEqual(calls[-1], "mho-start --own --power-off --yes", args)
            self.assertEqual(
                self.read(self.run_dir, "oos-mho-start.result"),
                "RESULT: the own start handed the board over at another setting than asked (%s); the own start's "
                "supplies: off\n" % other[len("RESULT: ") :],
            )
        self.write(self.data, "mho-own-start", "--timebase-ns 2000 --depth 1000 --scale-mv 20\n")
        r, calls = self.live("--boot", result=OWN_TB % (20, "2 us/div", "1k", 1))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        own = "mho-start --own --timebase-ns 2000 --depth 1000 --scale-mv 20"
        self.assertEqual(calls, [own + " --check", own + SAVED + " --yes"])

    def test_values_beyond_the_limits_leave_the_screen_on_the_board(self):
        why = "RESULT: refused: the trigger level is outside -225 to 225 mV at the offset 0 mV; nothing switched on"
        r, calls = self.live("--level-mv", "226", ui_args="--hw --mho-own", check=why, check_rc=2)
        self.assertEqual((r.returncode, calls), (2, ["mho-start --own --level-mv 226 --check"]))
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw --mho-own\n", "the screen stays on the board")
        self.assertNotIn("oos-ui restarts", r.stdout)
        self.assertEqual(self.read(self.run_dir, "oos-mho-start.result"), why + "\n")

    def test_at_boot_the_offset_and_level_come_from_the_owners_file(self):
        path = os.path.join(self.data, "mho-own-start")
        self.write(self.data, "mho-own-start", "--scale-mv 20 --offset-mv -150 --level-mv 150\n")
        r, calls = self.live("--boot", result=OWN_AT % (20, 1))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        own = "mho-start --own --scale-mv 20 --offset-mv -150 --level-mv 150"
        self.assertEqual(calls, [own + " --check", own + SAVED + " --yes"])
        r, calls = self.live("--boot", "--offset-mv", "5")
        self.assertEqual((r.returncode, calls), (2, []))
        self.assertIn("usage", r.stderr)
        for text, why in [
            ("--offset-mv *\n", "--offset-mv takes whole millivolts"),
            ("--scale-mv 2x\n", "--scale-mv takes whole millivolts per division"),
            ("--offset-mv -150 --yes\n", NOT_AN_OPTION),
            ("offset=-150\n", NOT_AN_OPTION),
            ("--depth 1e6\n", "--depth takes whole points"),
            ("--offset-mv -150\n--level-mv 150\n", "more than one line"),
            ("--offset-mv " + "0" * 260 + "\n", "longer than 256 bytes"),
        ]:
            self.write(self.data, "mho-own-start", text)
            r, calls = self.live("--boot")
            self.assertEqual((r.returncode, calls), (2, []), text)
            self.assertEqual(
                self.read(self.run_dir, "oos-mho-start.result"),
                "RESULT: refused: %s: %s; nothing switched on\n" % (path, why),
            )
        os.remove(path)
        for make in [lambda: os.symlink(os.path.join(self.data, "none"), path), lambda: os.mkfifo(path)]:
            make()
            r, calls = self.live("--boot")
            self.assertEqual((r.returncode, calls), (2, []))
            self.assertEqual(
                self.read(self.run_dir, "oos-mho-start.result"),
                "RESULT: refused: %s: not a regular file; nothing switched on\n" % path,
            )
            os.remove(path)
        r, calls = self.live("--boot")
        self.assertEqual((r.returncode, calls), (2, []), "no file: the snapshot's start, without a snapshot")

    def test_the_snapshot_start_only_with_a_snapshot(self):
        r, calls = self.live(os.path.join(self.data, "mho-snapshot.txt"))
        self.assertEqual((r.returncode, calls), (2, []))
        self.assertIn("RESULT: no snapshot", self.read(self.run_dir, "oos-mho-start.result"))
        snap = self.write(self.data, "mho-snapshot.txt", "")
        r, calls = self.live(snap, result="RESULT: IT MEASURES: the probe compensation signal on CH1")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(calls, ["mho-start --snapshot %s --yes" % snap])
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "--hw\n")
        r, _ = self.live(snap, result="RESULT: a frame was read, but no variant held the square wave", rc=1)
        self.assertEqual(r.returncode, 0, "a frame read hands over, as before")
        r, _ = self.live(snap, result=OWN % 1)
        self.assertEqual(r.returncode, 1, "a snapshot start is judged by its own tokens")

    def test_off_and_unknown_arguments(self):
        self.loop("demo", "--hw")
        r, calls = self.live("off", ui_args=None)
        self.assertEqual((r.returncode, calls), (0, []), r.stderr)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n")
        r, calls = self.live("/oos/mho-snapshot.txt")
        self.assertEqual((r.returncode, calls), (2, []))
        self.assertIn("no snapshot", r.stderr)


if __name__ == "__main__":
    unittest.main()
