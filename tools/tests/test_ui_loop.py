# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""oos-ui-loop and its exit ledger oos-ui-exits with a fake oos-ui that exits with scripted codes, injected uptime and
boot id, and faults in the ledger's writes; the crash archive before the first start (oos-crash-save, its own tests in
test_crash_save.py). No card, no scope."""
import fcntl
import hashlib
import os
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "rootfs/initramfs/bin"

# One line per start: the status, then `+N` (the uptime goes on N s), `off` (stopped on purpose, as oos-update's
# stop_ui does) or `kill:SIG` (killed by a signal). An empty script stops it as stop_ui does.
FAKE_UI = r"""#!/bin/sh
PATH=$HOST_PATH
echo "ui $*" >> "$DIR/trace"
echo "$$ ${OOS_UI_GENERATION-none}" >> "$DIR/launches"
line=$(head -n 1 "$DIR/codes")
tail -n +2 "$DIR/codes" > "$DIR/codes.next"; mv "$DIR/codes.next" "$DIR/codes"
if [ -n "$WAIT_STABLE" ]; then echo $$ > "$DIR/ui.pid"; fi
[ -n "$line" ] || { : > "$OOS_TMP/oos-ui.off"; exit 143; }
set -- $line
code=$1; shift
for w; do
    case $w in
    +*) up=$(cut -d' ' -f1 "$DIR/proc/uptime"); up=${up%%.*}; echo "$((up + ${w#+})).25 0.00" > "$DIR/proc/uptime"
        if [ -n "$WAIT_STABLE" ]; then
            : > "$DIR/advanced"; i=0
            while grep -q '^exit' "$DIR/oos/oos-ui.exits" && [ $i -lt 200 ]; do sleep 0.05; i=$((i + 1)); done
            grep -q '^exit' "$DIR/oos/oos-ui.exits" && echo "not cleared while running" >> "$DIR/trace"
        fi ;;
    off) : > "$OOS_TMP/oos-ui.off" ;;
    hold) while [ ! -e "$DIR/release" ]; do sleep 0.05; done ;;
    kill:*) kill -"${w#kill:}" $$ ;;
    esac
done
exit "$code"
"""
# The delays between starts are recorded; the stable timer's 600 s pass at once when WAIT_STABLE is set (after the
# fake oos-ui moved the uptime on), else never. With REAL_SLEEP every sleep takes its time.
FAKE_SLEEP = r"""#!/bin/sh
PATH=$HOST_PATH
if [ "$1" = 600 ]; then
    [ -z "$REAL_SLEEP" ] || exec sleep 600
    [ -n "$WAIT_STABLE" ] || exit 1
    i=0; while [ ! -e "$DIR/advanced" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i + 1)); done
    exit 0
fi
echo "sleep $1" >> "$DIR/trace"
[ -z "$REAL_SLEEP" ] || exec sleep "$1"
"""
# The n-th rename of the ledger (FAIL_MV_AT) fails.
FAKE_MV = r"""#!/bin/sh
# only the ledger's renames count, not those of the loop's launch record
case "$*" in *oos-ui.exits*) ;; *) PATH=$HOST_PATH; exec mv "$@" ;; esac
n=$(($(cat "$DIR/mv.count" 2>/dev/null || echo 0) + 1)); echo $n > "$DIR/mv.count"
[ "$n" = "${FAIL_MV_AT:-0}" ] && exit 1
PATH=$HOST_PATH
exec mv "$@"
"""


class Unit(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.d = d = Path(directory.name)
        for sub in ("bin", "tmp", "oos", "proc", "pstore"):
            (d / sub).mkdir()
        self.mounts(True)
        (d / "proc/uptime").write_text("100.50 90.00\n")
        (d / "boot_id").write_text("1b2c3d4e-0000-4000-8000-00000000000a\n")
        (d / "tmp/oos-ui.args").write_text("--hw --afe\n")
        fakes = {"oos-ui": FAKE_UI, "sleep": FAKE_SLEEP, "mv": FAKE_MV, "sync": 'exit "${SYNC_STATUS:-0}"',
                 "df": 'echo "Filesystem 1024-blocks Used Available Capacity Mounted on"\n'
                       'echo "/dev/mmcblk0p1 16384 4384 12000 27% $OOS_DATA"'}
        if not shutil.which("timeout"):
            fakes["timeout"] = 'shift\nexec "$@"'
        if not shutil.which("flock"):
            fakes["flock"] = "exit 0"
        for name, body in fakes.items():
            path = d / "bin" / name
            path.write_text(body if body.startswith("#!") else "#!/bin/sh\n" + body + "\n")
            path.chmod(0o755)
        self.env = dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", DIR=str(d), OOS_TMP=str(d / "tmp"),
                        OOS_DATA=str(d / "oos"), OOS_PROC=str(d / "proc"), OOS_UI=str(d / "bin/oos-ui"),
                        OOS_UI_EXITS=str(BIN / "oos-ui-exits"), OOS_BOOT_ID=str(d / "boot_id"),
                        OOS_UPTIME=str(d / "proc/uptime"), WAIT_STABLE="", HOST_PATH=os.environ["PATH"],
                        OOS_CRASH_SAVE=str(BIN / "oos-crash-save"), OOS_CONF=str(BIN / "oos-conf"),
                        OOS_CONF_FILES=str(d / "oos/system.conf"), OOS_PSTORE=str(d / "pstore"))

    def mounts(self, rw):
        line = f"/dev/mmcblk0p1 {self.d}/oos ext4 {'rw' if rw else 'ro'},noatime 0 0\n" if rw is not None else ""
        (self.d / "proc/mounts").write_text("proc /proc proc rw 0 0\n" + line)

    def loop(self, codes, keep_off=False, **env):
        if not keep_off:
            (self.d / "tmp/oos-ui.off").unlink(missing_ok=True)
        (self.d / "codes").write_text("".join(f"{c}\n" for c in codes))
        r = subprocess.run(["sh", str(BIN / "oos-ui-loop")], env=dict(self.env, **env), capture_output=True,
                           text=True, timeout=60)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        trace = (self.d / "trace").read_text().splitlines() if (self.d / "trace").exists() else []
        return [t for t in trace if t.startswith("sleep")], trace

    def exits(self, *args, **env):
        return subprocess.run(["sh", str(BIN / "oos-ui-exits"), *args], env=dict(self.env, **env),
                              capture_output=True, text=True, timeout=30)

    def ledger(self, where="oos"):
        f = self.d / where / "oos-ui.exits"
        return [line.split() for line in f.read_text().splitlines()] if f.exists() else []

    def log(self):
        f = self.d / "tmp/oos-ui.log"
        return [line for line in f.read_text().splitlines() if line.startswith("oos-ui-loop:")] if f.exists() else []


class Loop(Unit):
    def test_the_third_abnormal_exit_slows_the_restarts_down(self):
        sleeps, trace = self.loop([1, 1, 1, 1, 1])
        self.assertEqual(sleeps, ["sleep 2", "sleep 2", "sleep 10", "sleep 30", "sleep 30"])
        starts = [t for t in trace if t.startswith("ui")]
        self.assertEqual(starts, ["ui --hw --afe"] * 3 + ["ui --hw --afe --safe"] * 3)
        boot = (self.d / "boot_id").read_text().strip()
        self.assertEqual(self.ledger(), [["exit", boot, "100", "1"]] * 5)
        self.assertEqual(len(self.log()), 3)
        self.assertIn("abnormal exit 3 since the last run of 600 s: the next start waits 10 s", self.log()[0])

    def test_from_the_limit_on_outside_a_trial_oos_ui_starts_safe(self):
        _, trace = self.loop([1, 1, 1, 1])
        starts = [t for t in trace if t.startswith("ui")]
        self.assertEqual(starts, ["ui --hw --afe"] * 3 + ["ui --hw --afe --safe"] * 2)

    def test_a_trial_never_starts_safe(self):
        (self.d / "oos/update").mkdir()
        (self.d / "oos/update/state").write_text("current.build b\ntrial 1\nmode oneshot\n")
        _, trace = self.loop([1, 1, 1, 1])
        self.assertEqual([t for t in trace if t.startswith("ui")], ["ui --hw --afe"] * 5)

    def test_exit_75_counts_as_one_ordinary_abnormal_exit(self):
        sleeps, _ = self.loop([75, 75, 75])
        self.assertEqual(sleeps, ["sleep 2", "sleep 2", "sleep 10"])
        self.assertEqual([e[3] for e in self.ledger()], ["75", "75", "75"])

    def test_a_signal_counts_and_a_clean_exit_does_not(self):
        sleeps, _ = self.loop(["0 kill:SEGV", 0, 0, "0 kill:SEGV", "0 kill:KILL"])
        self.assertEqual(sleeps, ["sleep 2"] * 4 + ["sleep 10"])
        self.assertEqual([e[3] for e in self.ledger()], ["139", "139", "137"])

    def test_a_trial_keeps_the_restarts_of_today(self):
        (self.d / "oos/update").mkdir()
        (self.d / "oos/update/state").write_text("current.build b\ntrial 1\nmode oneshot\n")
        sleeps, _ = self.loop([1, 1, 1, 1, 1])
        self.assertEqual(sleeps, ["sleep 2"] * 5)
        self.assertEqual(len(self.ledger()), 5)
        self.assertEqual(self.log(), [])

    def test_a_stop_on_purpose_ends_the_loop_and_does_not_count(self):
        sleeps, trace = self.loop([1, "143 off"])
        self.assertEqual(sleeps, ["sleep 2"])
        self.assertEqual(len([t for t in trace if t.startswith("ui")]), 2)
        self.assertEqual([e[3] for e in self.ledger()], ["1"])
        (self.d / "trace").unlink()
        sleeps, trace = self.loop([1], keep_off=True)
        self.assertEqual(trace, [], "started although /tmp/oos-ui.off was there")

    def test_a_stop_in_the_wait_before_a_restart_leaves_no_loop_and_one_new_loop_starts_one_ui(self):
        def gone(pgid, within):
            end = time.monotonic() + within
            while time.monotonic() < end:
                try:
                    os.killpg(pgid, 0)
                # macOS answers EPERM for a group whose processes have all exited but are not reaped yet
                except (ProcessLookupError, PermissionError):
                    return True
                time.sleep(0.05)
            return False

        def starts():
            trace = self.d / "trace"
            return [t for t in trace.read_text().splitlines() if t.startswith("ui")] if trace.exists() else []

        # four exits already: after the next one the loop waits 30 s
        (self.d / "oos/oos-ui.exits").write_text("exit b00t 1 1\n" * 4)
        (self.d / "codes").write_text("1\n0 hold\n")
        env = dict(self.env, REAL_SLEEP="1")
        loop = ["sh", str(BIN / "oos-ui-loop")]
        first = subprocess.Popen(loop, env=env, start_new_session=True)
        second = None
        try:
            for _ in range(200):
                if "sleep 30" in (self.d / "trace").read_text() if (self.d / "trace").exists() else False:
                    break
                time.sleep(0.05)
            # oos-update's stop_ui: the marker, then TERM to the loop, which has no oos-ui to stop now
            t = time.monotonic()
            (self.d / "tmp/oos-ui.off").touch()
            os.kill(first.pid, 15)
            self.assertEqual(first.wait(timeout=10), 0)
            self.assertLess(time.monotonic() - t, 5, "the loop waited out its 30 s")
            self.assertTrue(gone(first.pid, 5), "a process of the stopped loop is left")
            # the failed kexec start: the marker goes, one loop starts again, and it alone starts oos-ui
            (self.d / "tmp/oos-ui.off").unlink()
            second = subprocess.Popen(loop, env=env, start_new_session=True)
            for _ in range(200):
                if len(starts()) == 2:
                    break
                time.sleep(0.05)
            time.sleep(0.5)
            self.assertEqual(len(starts()), 2)
        finally:
            (self.d / "tmp/oos-ui.off").touch()
            (self.d / "release").touch()
            for p in (first, second):
                if p is not None:
                    try:
                        p.wait(timeout=10)
                    finally:
                        try:
                            os.killpg(p.pid, 9)
                        # macOS answers EPERM, not ESRCH, for a group whose leader has exited
                        except (ProcessLookupError, PermissionError):
                            pass

    def test_a_run_of_600_s_clears_the_exits_before_it(self):
        self.loop([1, 1, "1 +599"])
        self.assertEqual(len(self.ledger()), 3)
        (self.d / "trace").unlink()
        sleeps, _ = self.loop(["1 +600", 1])
        self.assertEqual(sleeps, ["sleep 2", "sleep 2"])
        self.assertEqual([e[2] for e in self.ledger()], ["1299", "1299"])

    def test_a_long_run_is_marked_stable_while_it_goes_on(self):
        (self.d / "oos/oos-ui.exits").write_text("exit 0ld-b00t 50 1\nexit 0ld-b00t 60 1\nexit 0ld-b00t 70 1\n")
        # the fake oos-ui waits until the timer cleared the ledger, as before a power cut that ends the run
        sleeps, trace = self.loop(["0 +700"], WAIT_STABLE="1")
        self.assertNotIn("not cleared while running", trace)
        self.assertEqual(self.ledger(), [])
        self.assertEqual(sleeps, ["sleep 2"])

    def test_the_ledger_stays_in_tmp_without_a_writable_data_partition(self):
        for rw in (False, None):
            with self.subTest(rw=rw):
                self.mounts(rw)
                (self.d / "tmp/oos-ui.exits").unlink(missing_ok=True)
                sleeps, _ = self.loop([1, 1, 1])
                self.assertEqual(sleeps[-3:], ["sleep 2", "sleep 2", "sleep 10"])
                self.assertFalse((self.d / "oos/oos-ui.exits").exists())
                self.assertEqual(len(self.ledger("tmp")), 3)

    def test_a_ledger_that_cannot_be_written_restarts_as_today(self):
        (self.d / "oos/oos-ui.exits.new").mkdir()
        sleeps, trace = self.loop([1, 1, 1, 1, 1])
        self.assertEqual(sleeps, ["sleep 2"] * 5)
        self.assertEqual(len([t for t in trace if t.startswith("ui")]), 6)
        self.assertEqual(len(self.log()), 5)
        self.assertIn("the exit ledger is not available", self.log()[0])
        self.assertFalse((self.d / "oos/oos-ui.exits").exists())

    def test_a_failed_rename_keeps_the_entries_before_it(self):
        sleeps, _ = self.loop([1, 1, 1, 1], FAIL_MV_AT="3")
        self.assertEqual(sleeps, ["sleep 2", "sleep 2", "sleep 2", "sleep 10"])
        self.assertEqual(len(self.ledger()), 3)
        self.assertFalse((self.d / "oos/oos-ui.exits.new").exists())

    def test_a_failed_sync_is_reported_and_the_entry_kept(self):
        sleeps, _ = self.loop([1, 1, 1], SYNC_STATUS="1")
        self.assertEqual(sleeps, ["sleep 2"] * 3)
        self.assertEqual(len(self.ledger()), 3)

    def test_rcs_and_the_kexec_start_launch_the_same_loop(self):
        rcs = (ROOT / "rootfs/initramfs/etc/rcS").read_text()
        update = (ROOT / "fpgad/src/bin/oos-update.rs").read_text()
        self.assertIn("(setsid /bin/oos-ui-loop < /dev/null > /dev/null 2>&1 &)", rcs)
        self.assertIn('const UI_LOOP: &str = "/bin/oos-ui-loop";', update)
        for text in (rcs, update):
            self.assertNotIn("while [ ! -e /tmp/oos-ui.off ]", text)

    def test_the_loop_is_not_followed_as_oos_ui(self):
        # the watcher and stop_ui match /proc/PID/comm exactly, which keeps 15 characters of the file name
        self.assertNotEqual("oos-ui-loop"[:15], "oos-ui")
        if not Path("/proc/self/comm").exists():
            self.skipTest("no /proc on this host")
        shutil.copy(BIN / "oos-ui-loop", self.d / "bin/oos-ui-loop")
        (self.d / "codes").write_text("0 hold\n")
        p = subprocess.Popen([str(self.d / "bin/oos-ui-loop")], env=dict(self.env, WAIT_STABLE="1"))
        try:
            for _ in range(200):
                if (self.d / "ui.pid").exists() and (self.d / "ui.pid").read_text().strip():
                    break
                time.sleep(0.05)
            ui = int((self.d / "ui.pid").read_text())
            comm = lambda pid: Path(f"/proc/{pid}/comm").read_text().strip()
            self.assertEqual(comm(p.pid), "oos-ui-loop")
            parents = {}
            for e in Path("/proc").iterdir():
                if e.name.isdigit():
                    try:
                        parents[int(e.name)] = int((e / "stat").read_text().rsplit(")", 1)[1].split()[1])
                    except (OSError, IndexError, ValueError):
                        pass
            under, grown = {p.pid}, True
            while grown:
                more = {c for c, pp in parents.items() if pp in under} - under
                under |= more
                grown = bool(more)
            named = {pid for pid in under if Path(f"/proc/{pid}/comm").exists() and comm(pid) == "oos-ui"}
            self.assertEqual(named, {ui})
        finally:
            (self.d / "release").touch()
            (self.d / "tmp/oos-ui.off").touch()
            p.wait(timeout=30)


class Launches(Unit):
    """What the loop publishes for a caller that changes the screen (oos-mho-live): each launch, its end, and two locks
    that only the loop holds. Neither touches the exit ledger, its restarts or --safe."""

    def launches(self):
        f = self.d / "launches"
        return [line.split() for line in f.read_text().splitlines()] if f.exists() else []

    def ended(self):
        f = self.d / "tmp/oos-ui.ended"
        return f.read_text().splitlines() if f.exists() else []

    def started(self, count):
        for _ in range(200):
            if len(self.launches()) >= count:
                return self.launches()
            time.sleep(0.05)
        self.fail("no launch %d" % count)

    def stop(self, p):
        (self.d / "tmp/oos-ui.off").touch()
        (self.d / "release").touch()
        try:
            p.wait(timeout=30)
        finally:
            try:
                os.killpg(p.pid, 9)
            except ProcessLookupError:
                pass

    def test_each_launch_and_its_end_are_published_beside_the_ledger_in_tmp(self):
        # no writable /oos: the ledger is /tmp/oos-ui.exits, the launches' ends a file of their own
        self.mounts(None)
        sleeps, trace = self.loop([1, 1, 1, "0 off"])
        self.assertEqual(sleeps, ["sleep 2", "sleep 2", "sleep 10"])
        self.assertEqual([t for t in trace if t.startswith("ui")], ["ui --hw --afe"] * 3 + ["ui --hw --afe --safe"])
        launches = self.launches()
        self.assertEqual([g for _, g in launches], ["1", "2", "3", "4"])
        self.assertEqual(self.ended(), ["%s %s %s" % (g, pid, s) for (pid, g), s in zip(launches, (1, 1, 1, 0))])
        self.assertEqual((self.d / "tmp/oos-ui.launch").read_text(), "4 %s --hw --afe --safe\n" % launches[-1][0])
        self.assertEqual([e[0] for e in self.ledger("tmp")], ["exit"] * 3, "the stop on purpose is not counted")
        # a new loop (oos-update's after a failed kexec start) goes on with the generation of the boot
        self.loop(["0 off"])
        self.assertEqual(self.launches()[-1][1], "5")
        self.assertEqual(self.ended()[-1], "5 %s 0" % self.launches()[-1][0])
        self.assertEqual(len(self.ledger("tmp")), 3)

    @unittest.skipUnless(shutil.which("flock"), "no flock on this host")
    def test_no_launch_while_a_caller_holds_the_launch_lock_and_none_once_off(self):
        (self.d / "codes").write_text("0\n")
        with open(self.d / "tmp/oos-ui.launch.lock", "a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            p = subprocess.Popen(["sh", str(BIN / "oos-ui-loop")], env=self.env, start_new_session=True)
            try:
                time.sleep(1)
                self.assertEqual(self.launches(), [], "launched while the launch lock was held")
                (self.d / "tmp/oos-ui.off").touch()
                fcntl.flock(held, fcntl.LOCK_UN)
                self.assertEqual(p.wait(timeout=10), 0)
            finally:
                self.stop(p)
        self.assertEqual(self.launches(), [])
        self.assertFalse((self.d / "tmp/oos-ui.launch").exists())

    def test_a_sigterm_during_a_run_ends_the_loop_after_oos_ui_with_its_end_published(self):
        (self.d / "codes").write_text("7 hold\n")
        p = subprocess.Popen(["sh", str(BIN / "oos-ui-loop")], env=self.env, start_new_session=True)
        try:
            pid, _ = self.started(1)[0]
            os.kill(p.pid, 15)
            time.sleep(0.5)
            self.assertIsNone(p.poll(), "the loop ended before oos-ui")
            (self.d / "release").touch()
            self.assertEqual(p.wait(timeout=10), 0)
            self.assertEqual(self.ended(), ["1 %s 7" % pid])
            self.assertEqual(self.ledger(), [], "nothing counted, as for a stop on purpose")
            self.assertEqual(len(self.launches()), 1)
        finally:
            self.stop(p)

    def hooks(self, **fakes):
        """Test doubles in front of the loop's PATH, each a shell script body; the environment that uses them."""
        hook = self.d / "hook"
        hook.mkdir(exist_ok=True)
        for name, body in fakes.items():
            (hook / name).write_text("#!/bin/sh\n" + body + "\n")
            (hook / name).chmod(0o755)
        return {"PATH": f"{hook}:{self.env['PATH']}"}

    # the N-th `flock -u 7` (UNLOCK_AT) first stops oos-ui (`off`) or sends the loop a SIGTERM (`term`): the first is
    # the launch's, just before oos-ui would start, the second the loop's own after oos-ui ended
    UNLOCK_HOOK = r"""if [ "$*" = "-u 7" ]; then
    n=$(($(cat "$DIR/unlock.count" 2>/dev/null || echo 0) + 1)); echo $n > "$DIR/unlock.count"
    if [ "$n" = "$UNLOCK_AT" ]; then
        case $HOOK in off) : > "$OOS_TMP/oos-ui.off" ;; term) kill -TERM $PPID ;; esac
    fi
fi
PATH=$HOST_PATH
exec flock "$@"
"""

    def test_a_launch_that_cannot_be_published_starts_no_oos_ui(self):
        # the pause after it stops the loop; the stable timer's never passes
        env = self.hooks(sleep='[ "$1" = 600 ] && exit 1\necho "sleep $1" >> "$DIR/trace"; : > "$OOS_TMP/oos-ui.off"')
        for blocked in ("oos-ui.launch.new", "oos-ui.launch"):
            with self.subTest(blocked=blocked):
                (self.d / "tmp" / blocked).mkdir()
                (self.d / "trace").unlink(missing_ok=True)
                (self.d / "tmp/oos-ui.log").unlink(missing_ok=True)
                sleeps, trace = self.loop(["0"], **env)
                self.assertEqual(trace, ["sleep 2"], "oos-ui started without its launch published")
                self.assertEqual((self.launches(), self.ended(), self.ledger()), ([], [], []))
                self.assertIn("oos-ui-loop: launch 1 could not be published in %s/tmp/oos-ui.launch: oos-ui did not "
                              "start, nothing counted" % self.d, self.log())
                (self.d / "tmp" / blocked).rmdir()

    @unittest.skipUnless(shutil.which("flock"), "no flock on this host")
    def test_a_stop_after_the_locked_check_starts_no_oos_ui(self):
        env = self.hooks(flock=self.UNLOCK_HOOK)
        sleeps, trace = self.loop(["0"], UNLOCK_AT="1", HOOK="off", **env)
        self.assertEqual((trace, self.launches()), ([], []), "oos-ui started after /tmp/oos-ui.off")
        g, pid, _ = (self.d / "tmp/oos-ui.launch").read_text().split(" ", 2)
        self.assertEqual(self.ended(), ["1 %s 1" % pid], "the launch's end is published")
        self.assertEqual((g, self.ledger()), ("1", []))

    @unittest.skipUnless(shutil.which("flock"), "no flock on this host")
    def test_a_sigterm_before_the_end_is_recorded_waits_for_its_record(self):
        env = self.hooks(flock=self.UNLOCK_HOOK)
        sleeps, trace = self.loop([7], UNLOCK_AT="2", HOOK="term", **env)
        pid, _ = self.launches()[0]
        self.assertEqual(self.ended(), ["1 %s 7" % pid])
        self.assertEqual((len(self.launches()), sleeps, self.ledger()), (1, [], []))

    @unittest.skipUnless(shutil.which("flock"), "no flock on this host")
    def test_a_sigterm_ends_the_wait_for_the_run_lock_at_once(self):
        (self.d / "codes").write_text("0\n")
        with open(self.d / "tmp/oos-ui.run.lock", "a") as held:
            fcntl.flock(held, fcntl.LOCK_SH)
            p = subprocess.Popen(["sh", str(BIN / "oos-ui-loop")], env=self.env, start_new_session=True)
            try:
                with open(self.d / "tmp/oos-ui.launch.lock", "a") as launch:
                    for _ in range(200):
                        try:
                            fcntl.flock(launch, fcntl.LOCK_EX | fcntl.LOCK_NB)
                            fcntl.flock(launch, fcntl.LOCK_UN)
                        except OSError:
                            break
                        time.sleep(0.05)
                    else:
                        self.fail("the loop never took its launch lock")
                    os.kill(p.pid, 15)
                    self.assertEqual(p.wait(timeout=5), 0)
                    fcntl.flock(launch, fcntl.LOCK_EX | fcntl.LOCK_NB)
            finally:
                self.stop(p)
        self.assertEqual(self.launches(), [])

    def test_no_lock_is_passed_on(self):
        if not Path("/proc/self/fd").exists():
            self.skipTest("no /proc on this host")
        (self.d / "codes").write_text("0 hold\n")
        p = subprocess.Popen(["sh", str(BIN / "oos-ui-loop")], env=dict(self.env, REAL_SLEEP="1"),
                             start_new_session=True)
        try:
            self.started(1)
            time.sleep(0.5)
            locks = {str(self.d / "tmp/oos-ui.launch.lock"), str(self.d / "tmp/oos-ui.run.lock")}
            holders = {}
            for e in Path("/proc").iterdir():
                if not e.name.isdigit():
                    continue
                try:
                    if os.getsid(int(e.name)) != p.pid:
                        continue
                    held = {os.readlink(fd) for fd in (e / "fd").iterdir()} & locks
                except OSError:
                    continue
                if held:
                    holders[int(e.name)] = held
            self.assertEqual(holders, {p.pid: locks}, "only the loop holds its locks (oos-ui, the timer, a sleep not)")
        finally:
            self.stop(p)


PANIC = b"Panic#1 Part1\n<0>[   41.250000] Kernel panic - not syncing: sysrq triggered crash\n"
# timeout as it would end oos-crash-save after its 20 s, with no real wait: EXPIRE is its status then (GNU 124,
# BusyBox the stopped program's, 143 for its TERM)
FAKE_TIMEOUT = r"""#!/bin/sh
echo "timeout $*" >> "$DIR/trace"
case $2 in *crash-save) [ -z "$EXPIRE" ] || exit "$EXPIRE" ;; esac
shift
exec "$@"
"""


class CrashArchive(Unit):
    """oos-crash-save runs once before the first start, with boot.watchdog = on; it never holds the start up."""

    def setUp(self):
        super().setUp()
        (self.d / "oos/system.conf").write_text("boot.watchdog = on\n")
        (self.d / "pstore/dmesg-ramoops-0").write_bytes(PANIC)
        # rcS ran the watchdog step's panic counter before the loop: it has seen the record
        (self.d / "oos/panic-restarts").write_text(f"seen {hashlib.md5(PANIC).hexdigest()}\n")
        self.key = hashlib.md5(PANIC).hexdigest()[:12]

    def starts(self, trace):
        return [t for t in trace if t.startswith("ui")]

    def test_a_panic_and_a_stale_marker_count_once(self):
        # a start before was cut after its count and before its mark: the archive is in place, the ledger has the
        # count, pstore still has the record; and a copy it never finished lies beside it
        crash = self.d / "oos/crash"
        done = crash / f"1-19700101T000041Z-{self.key}"
        done.mkdir(parents=True)
        (done / "dmesg-ramoops-0").write_bytes(PANIC)
        (done / "info").write_text("reason panic\n")
        (crash / ".new").mkdir()
        (crash / ".new/dmesg-ramoops-0").write_bytes(PANIC[:20])
        (self.d / "oos/oos-ui.exits").write_text(f"panic 0ld-b00t 30 {self.key}\n")
        _, trace = self.loop(["143 off"])
        self.assertEqual(len(self.starts(trace)), 1)
        self.assertEqual(self.ledger(), [["panic", "0ld-b00t", "30", self.key]])
        self.assertEqual(sorted(p.name for p in crash.iterdir()), [done.name])
        self.assertTrue((done / "counted").exists())
        self.assertEqual(list((self.d / "pstore").iterdir()), [])
        # the next start finds pstore empty: nothing more is counted
        (self.d / "boot_id").write_text("next-boot\n")
        _, trace = self.loop(["143 off"])
        self.assertEqual(len(self.ledger()), 1)
        self.assertIn("oos-crash-save: no panic or oops record", (self.d / "tmp/oos-ui.log").read_text())

    def test_the_panic_counts_before_the_first_start(self):
        (self.d / "oos/oos-ui.exits").write_text("exit b00t 50 1\nexit b00t 60 1\n")
        sleeps, trace = self.loop([1, "143 off"])
        # two exits and the panic before the first start, the exit after it is the fourth: the next start waits 30 s
        self.assertEqual(sleeps, ["sleep 30"])
        self.assertEqual([e[0] for e in self.ledger()], ["exit", "exit", "panic", "exit"])
        self.assertEqual(len(self.starts(trace)), 2)

    def test_with_the_key_off_the_record_stays_and_nothing_is_counted(self):
        (self.d / "oos/system.conf").write_text("boot.watchdog = off\n")
        _, trace = self.loop(["143 off"])
        self.assertEqual(len(self.starts(trace)), 1)
        self.assertEqual(self.ledger(), [])
        self.assertFalse((self.d / "oos/crash").exists())
        self.assertEqual([p.name for p in (self.d / "pstore").iterdir()], ["dmesg-ramoops-0"])

    def test_a_failing_or_hanging_crash_save_does_not_hold_the_start_up(self):
        failing = self.d / "bin/oos-crash-save"
        failing.write_text("#!/bin/sh\nexit 3\n")
        failing.chmod(0o755)
        (self.d / "bin/timeout").write_text(FAKE_TIMEOUT)
        (self.d / "bin/timeout").chmod(0o755)
        stopped = "stopped after 20 s (status {})"
        for crash, expire, said in ((failing, "", "ended with status 3"), (BIN / "oos-crash-save", "124",
                                    stopped.format(124)), (BIN / "oos-crash-save", "143", stopped.format(143))):
            with self.subTest(said=said):
                (self.d / "trace").unlink(missing_ok=True)
                (self.d / "tmp/oos-ui.log").unlink(missing_ok=True)
                _, trace = self.loop(["143 off"], OOS_CRASH_SAVE=str(crash), EXPIRE=expire)
                # bounded by 20 s, then oos-ui starts at once
                self.assertEqual(trace[0], f"timeout 20 {crash}")
                self.assertEqual(len(self.starts(trace)), 1)
                self.assertEqual(self.log(), [f"oos-ui-loop: oos-crash-save {said}; oos-ui starts as without it"])
        self.assertEqual([p.name for p in (self.d / "pstore").iterdir()], ["dmesg-ramoops-0"])


# tools/device-deploy.sh with an ssh that runs its command here, /tmp/ moved into the test's directory, and stand-ins
# on the scope's PATH: setsid writes down what would start, sleep is short.
FAKE_SSH = r"""#!/bin/sh
for cmd; do :; done
echo "$cmd" >> "$DIR/ssh.log"
cmd=$(printf '%s\n' "$cmd" | sed "s#/tmp/#$DIR/tmp/#g")
pre=
[ ! -x "$DIR/scope/kill" ] || pre='kill() { "$DIR/scope/kill" "$@"; }; '
PATH="$DIR/scope:$PATH" exec sh -c "$pre$cmd"
"""
# A process table of the scope in $DIR/procs, one line `PID ENDS NAME ARGS...`: ENDS is `term` (ends on any signal),
# `kill` (on SIGKILL only) or `stuck` (never). pidof matches NAME exactly, as busybox's matches the process name.
TABLE = {
    "pidof": r"""awk -v names=" $* " 'index(names, " " $3 " ") { printf "%s ", $1; f = 1 }
    END { if (f) print ""; exit !f }' "$DIR/procs"
""",
    "ps": r"""echo 'PID   USER     TIME  COMMAND'
awk '{ pid = $1; $1 = $2 = $3 = ""; sub(/^ +/, ""); print pid " root 0:00 " $0 }' "$DIR/procs"
""",
    "kill": r"""sig=TERM
case $1 in -*) sig=${1#-}; shift ;; esac
for p; do
    echo "$sig $p" >> "$DIR/kills"
    awk -v p="$p" -v s="$sig" '!($1 == p && ($2 == "term" || ($2 == "kill" && s == "KILL")))' \
        "$DIR/procs" > "$DIR/procs.n"
    PATH=$HOST_PATH mv "$DIR/procs.n" "$DIR/procs"
done""",
}
# The real processes of this test by their exact /proc/PID/comm, as busybox's pidof matches them
REAL_PIDOF = r"""f=1
for d in /proc/[0-9]*; do
    IFS= read -r c 2>/dev/null < "$d/comm" || continue
    for n; do
        if [ "$c" = "$n" ] && tr '\0' '\n' < "$d/environ" 2>/dev/null | grep -qxF "DIR=$DIR"; then
            printf '%s ' "${d#/proc/}"; f=0
        fi
    done
done
exit $f"""


class DeployStop(Unit):
    """The stop guard of tools/device-deploy.sh ends the installed loop by name, also in its wait before a restart."""

    def scope(self, fakes):
        for name, body in dict(fakes, ssh=FAKE_SSH, setsid='echo "$*" >> "$DIR/started"',
                               sleep="PATH=$HOST_PATH sleep 0.05").items():
            path = self.d / ("host" if name == "ssh" else "scope") / name
            path.parent.mkdir(exist_ok=True)
            path.write_text(body if body.startswith("#!") else "#!/bin/sh\n" + body + "\n")
            path.chmod(0o755)

    def restore(self):
        env = dict(self.env, PATH=f"{self.d}/host:{self.env['PATH']}")
        return subprocess.run(["sh", str(ROOT / "tools/device-deploy.sh"), "scope.invalid", "--restore"], env=env,
                              capture_output=True, text=True, timeout=60)

    def read(self, name):
        f = self.d / name
        return f.read_text().splitlines() if f.exists() else []

    def started(self):
        # the start runs in the background on the scope, after its ssh session ended
        for _ in range(100):
            if self.read("started"):
                break
            time.sleep(0.05)
        return self.read("started")

    def table(self, *procs):
        self.scope(TABLE)
        (self.d / "procs").write_text("".join(f"{p}\n" for p in procs))
        (self.d / "tmp/oos-ui.off").unlink(missing_ok=True)
        return self.restore()

    def test_the_installed_loop_between_restarts_is_ended_before_the_marker_goes(self):
        # no oos-ui runs, the loop waits before its next start: the guard must not take that for "stopped"
        r = self.table("20 term oos-ui-loop {oos-ui-loop} /bin/sh /bin/oos-ui-loop")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.read("kills"), ["TERM 20"])
        self.assertEqual(self.read("procs"), [])
        self.assertFalse((self.d / "tmp/oos-ui.off").exists())
        # restored through the installed loop, so its restart policy holds again; an older image gets the inline one
        self.assertEqual(len(self.started()), 1)
        self.assertIn("then exec /bin/oos-ui-loop; fi; while [ ! -e", self.started()[0])

    def test_a_loop_that_ignores_sigterm_gets_sigkill_after_10_s(self):
        r = self.table("20 kill oos-ui-loop {oos-ui-loop} /bin/sh /bin/oos-ui-loop")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.read("kills"), ["TERM 20"] * 10 + ["KILL 20"])
        self.assertEqual(len(self.started()), 1)

    def test_a_loop_that_stays_keeps_the_marker_and_nothing_starts(self):
        r = self.table("20 stuck oos-ui-loop {oos-ui-loop} /bin/sh /bin/oos-ui-loop")
        self.assertEqual(r.returncode, 1)
        self.assertIn("oos-ui or its loop still runs after 15 s", r.stderr)
        self.assertTrue((self.d / "tmp/oos-ui.off").exists())
        self.assertFalse(any(c.startswith(("rm -f /tmp/oos-ui.off", "(setsid")) for c in self.read("ssh.log")))

    def test_the_inline_loop_of_a_deployed_ui_is_still_waited_for(self):
        loop = f"while [ ! -e {self.d}/tmp/oos-ui.off2 ]; do /tmp/oos-ui.new --hw --afe; sleep 2; done"
        r = self.table(f"30 stuck sh sh -c {loop}")
        self.assertEqual(r.returncode, 1)
        self.assertIn("oos-ui.new or its loop still runs", r.stderr)
        self.assertTrue((self.d / "tmp/oos-ui.off2").exists())
        self.assertEqual(self.read("kills"), [])
        self.assertFalse(any(c.startswith(("touch /tmp/oos-ui.off;", "(setsid")) for c in self.read("ssh.log")))

    def test_a_real_loop_in_its_wait_is_gone_when_the_guard_returns(self):
        if not Path("/proc/self/comm").exists():
            self.skipTest("no /proc on this host")
        self.scope({"pidof": REAL_PIDOF, "ps": "exit 0"})
        # four exits already: after the next one the loop waits 30 s
        (self.d / "oos/oos-ui.exits").write_text("exit b00t 1 1\n" * 4)
        (self.d / "codes").write_text("1\n")
        p = subprocess.Popen([str(BIN / "oos-ui-loop")], env=dict(self.env, REAL_SLEEP="1"), start_new_session=True)
        try:
            for _ in range(200):
                if "sleep 30" in "".join(self.read("trace")):
                    break
                time.sleep(0.05)
            self.assertIn("sleep 30", self.read("trace"))
            t = time.monotonic()
            r = self.restore()
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertIsNotNone(p.poll(), "the loop still waits after the guard returned")
            self.assertEqual(p.returncode, 0)
            self.assertLess(time.monotonic() - t, 10, "the guard waited out the loop's 30 s")
            self.assertEqual(len(self.started()), 1)
            self.assertEqual(len([t for t in self.read("trace") if t.startswith("ui")]), 1)
        finally:
            (self.d / "tmp/oos-ui.off").touch()
            try:
                os.killpg(p.pid, 9)
            # macOS answers EPERM, not ESRCH, for a group whose leader has exited
            except (ProcessLookupError, PermissionError):
                pass
            p.wait(timeout=10)


class Ledger(Unit):
    def uptime(self, s):
        (self.d / "proc/uptime").write_text(f"{s}.10 1.00\n")

    def test_entries_carry_the_boot_id_and_a_power_cut_neither_counts_nor_clears(self):
        self.assertEqual(self.exits("end", "1", "90").stdout, "1\n")
        self.uptime(200)
        self.assertEqual(self.exits("end", "75", "150").stdout, "2\n")
        # the next start: another boot id, the uptime from 0 again; the run before the power cut left nothing
        (self.d / "boot_id").write_text("second-boot\n")
        self.uptime(20)
        self.assertEqual(self.exits("end", "139", "10").stdout, "3\n")
        self.assertEqual([e[1] for e in self.ledger()], ["1b2c3d4e-0000-4000-8000-00000000000a"] * 2 + ["second-boot"])
        self.assertEqual(self.exits("count").stdout, "3\n")

    def test_stable_clears_only_after_600_s_of_this_run(self):
        self.exits("end", "1", "90")
        self.uptime(699)
        self.assertEqual(self.exits("stable", "100").returncode, 0)
        self.assertEqual(len(self.ledger()), 1)
        self.uptime(700)
        self.assertEqual(self.exits("stable", "100").stdout, "")
        self.assertEqual(self.ledger(), [])
        self.assertEqual(self.exits("count").stdout, "0\n")

    def test_damaged_lines_are_left_out_and_the_ledger_stays_small(self):
        (self.d / "oos/oos-ui.exits").write_text("exit a 1 1\ngarbage\nexit b 2\nexit c 3 1 x\nexit d 4 1\n")
        self.assertEqual(self.exits("count").stdout, "2\n")
        for i in range(12):
            self.exits("end", "1", "100")
        self.assertEqual(len(self.ledger()), 9)
        self.assertEqual(self.exits("count").stdout, "9\n")

    def test_bad_input_is_refused_without_a_write(self):
        for args in (("end", "x", "1"), ("end", "1"), ("stable",), ("reset",)):
            with self.subTest(args=args):
                self.assertEqual(self.exits(*args).returncode, 1)
        (self.d / "boot_id").write_text("")
        self.assertEqual(self.exits("end", "1", "1").returncode, 1)
        self.assertFalse((self.d / "oos/oos-ui.exits").exists())

    def test_a_panic_counts_once_per_key_and_a_long_run_clears_it(self):
        self.assertEqual(self.exits("panic", "0123456789ab").stdout, "1\n")
        self.assertEqual(self.exits("panic", "0123456789ab").stdout, "1\n")
        self.assertEqual(self.exits("end", "1", "90").stdout, "2\n")
        self.assertEqual(self.exits("panic", "ba9876543210").stdout, "3\n")
        self.assertEqual([e[0] for e in self.ledger()], ["panic", "exit", "panic"])
        self.assertEqual(self.exits("panic", "bad key").returncode, 1)
        self.uptime(800)
        self.exits("stable", "100")
        self.assertEqual(self.exits("count").stdout, "0\n")

    @unittest.skipUnless(shutil.which("flock"), "no flock on this host")
    def test_writers_at_once_lose_no_entry(self):
        procs = [subprocess.Popen(["sh", str(BIN / "oos-ui-exits"), "end", "1", "100"], env=self.env,
                                  stdout=subprocess.DEVNULL) for _ in range(8)]
        for p in procs:
            self.assertEqual(p.wait(timeout=30), 0)
        self.assertEqual(len(self.ledger()), 8)


if __name__ == "__main__":
    unittest.main()
