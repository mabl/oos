# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The MHO900 board scripts' boot gate and acquisition hand-over, tested without hardware."""
import fcntl
import os
import stat
import subprocess
import sys
import tempfile
import unittest

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
BOARD = os.path.join(ROOT, "rootfs", "board", "mho", "bin", "oos-board")
LIVE = os.path.join(ROOT, "rootfs", "board", "mho", "bin", "oos-mho-live")
OWN_TB = "RESULT: acquiring CH1 at 1 MOhm, DC, %d mV/div, %s, %s points, edge trigger on CH1 (own start %016x)"
OWN_AT = OWN_TB.replace("%s, %s", "200 us/div, 10k", 1)
OWN = OWN_AT.replace("%d", "50", 1)
NOT_AN_OPTION = "a word that is not --channel LIST, --scale-mv MV, --offset-mv MV, --level-mv MV, --timebase-ns NS or --depth N"
BAD_CHANNELS = "--channel takes a comma-separated list of unique channels 1 to 4 in ascending order"
# the selection the check took without --channel (oos-fpgad's SELECTION line: the saved setup's, or CH1 alone), given
# to the start
SAVED = " --channel 1 --trigger-channel 1"


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.data, self.run_dir, self.bin = (os.path.join(self.tmp.name, d) for d in ("oos", "tmp", "bin"))
        for d in (self.data, self.run_dir, self.bin):
            os.makedirs(d)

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
    def flock(self):
        """`flock -n FD` as busybox's: the lock of the open file FD (inherited, so the shell's), without waiting."""
        shim = "#!%s\nimport fcntl, sys\ntry:\n    fcntl.flock(int(sys.argv[2]), fcntl.LOCK_EX | fcntl.LOCK_NB)\n" % (
            sys.executable
        )
        shim += "except OSError:\n    sys.exit(1)\n"
        self.write(self.bin, "flock", shim, stat.S_IRWXU)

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
        elif fail_publish == "args":
            # Replace rcS's arguments only after the start succeeds.
            with open(fpgad) as f:
                script = f.read()
            before = 'echo "---- power"'
            script = script.replace(before, 'rm -f "$OOS_TMP/oos-ui.args"; mkdir "$OOS_TMP/oos-ui.args"\n' + before)
            self.write(self.bin, "oos-fpgad", script, stat.S_IRWXU)
        self.write(self.bin, "killall", "#!/bin/sh\nexit 0\n", stat.S_IRWXU)
        self.write(self.bin, "sleep", "#!/bin/sh\nexit 0\n", stat.S_IRWXU)
        self.flock()
        if ui_args_file:
            self.write(self.run_dir, "oos-ui.args", ui_args + "\n")
        env = dict(
            os.environ,
            OOS_DATA=self.data,
            OOS_TMP=self.run_dir,
            OOS_FPGAD=fpgad,
            OOS_BOARD_BIN=board,
            PATH=self.bin + os.pathsep + os.environ["PATH"],
        )
        r = subprocess.run(["sh", LIVE, *args], env=env, capture_output=True, text=True)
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
        r, calls = self.live(
            "--own", "--channel", "1,4", rc=2, result="RESULT: refused: CH4's calibration is outside its limits",
            ui_args="--hw --mho-own",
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
        r, calls = self.live("off", ui_args="--hw --mho-own")
        self.assertEqual((r.returncode, calls, self.board_calls), (0, [], ["ui-args"]))
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n")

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
        self.flock()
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
        r, _ = self.live(ui_args="--hw --mho-own", result="RESULT: refused: oos-ui (pid 7) drives it", rc=2)
        self.assertEqual(r.returncode, 1)
        self.assertIn("oos-ui restarts in a few seconds", r.stdout)
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n", "the demo's arguments")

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
        r, calls = self.live("off", ui_args="--hw")
        self.assertEqual((r.returncode, calls), (0, []))
        self.assertEqual(self.read(self.run_dir, "oos-ui.args"), "\n")
        r, calls = self.live("/oos/mho-snapshot.txt")
        self.assertEqual((r.returncode, calls), (2, []))
        self.assertIn("no snapshot", r.stderr)


if __name__ == "__main__":
    unittest.main()
