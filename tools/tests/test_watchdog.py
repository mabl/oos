# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""The watchdog kicker oos-watchdog with a fake BusyBox `watchdog` and a fake device file, and the panic counter
oos-panic-count with a fake pstore and /oos. Injected uptime, no card, no scope. The waits only bound a test that
would otherwise hang (generous, never the thing a test checks); nothing depends on how fast the computer is."""
import os
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "rootfs/initramfs/bin"

# One line of $DIR/plan per start: `exit RC [+S]` (exits at once, the uptime S s on) or `run` (pings the device until
# a signal: TERM writes the magic close `V` first, as BusyBox `watchdog` does). No line: `run`.
FAKE_WATCHDOG = r"""#!/bin/sh
echo "watchdog $*" >> "$DIR/trace"
n=$(($(cat "$DIR/starts" 2>/dev/null || echo 0) + 1)); echo $n > "$DIR/starts"
echo $$ > "$DIR/watchdog.pid"
set -- $(sed -n "${n}p" "$DIR/plan")
if [ "${1:-run}" = exit ]; then
    if [ -n "$3" ]; then up=$(cut -d' ' -f1 "$DIR/uptime"); echo "$((${up%%.*} + ${3#+})).50 0.00" > "$DIR/uptime"; fi
    exit "$2"
fi
trap 'printf V >> "$OOS_WATCHDOG_DEV"; exit 0' TERM
while :; do printf . >> "$OOS_WATCHDOG_DEV"; PATH=$HOST_PATH sleep 0.05; done
"""
# Records each delay; one named in $HOLD waits until it is killed, the others pass at once.
FAKE_SLEEP = r"""#!/bin/sh
echo "sleep $1" >> "$DIR/trace"
case " $HOLD " in *" $1 "*) PATH=$HOST_PATH; exec sleep 600 ;; esac
exit 0
"""


def signal_until(process, sig, what, check):
    """Send `sig` until `check` holds. The kicker misses a signal that comes between its `sleep N &` and the
    `sp=$!` after it (the handler runs first and finds no sleep to end), so on a busy computer one send may be lost;
    another one, sent once the kicker waits, is answered the same way."""
    deadline = time.monotonic() + 120
    while True:
        process.send_signal(sig)
        end = time.monotonic() + 1
        while not check():
            if time.monotonic() > deadline:
                raise AssertionError("timed out waiting for " + what)
            if time.monotonic() > end:
                break
            time.sleep(0.02)
        else:
            return


def wait_for(what, check):
    deadline = time.monotonic() + 120
    while not check():
        if time.monotonic() > deadline:
            raise AssertionError("timed out waiting for " + what)
        time.sleep(0.02)


class Kicker(unittest.TestCase):
    def start(self, plan, hold=""):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.d = d = Path(directory.name)
        for sub in ("bin", "tmp", "proc"):
            (d / sub).mkdir()
        (d / "uptime").write_text("100.25 90.00\n")
        (d / "plan").write_text("".join(line + "\n" for line in plan))
        (d / "dev").write_text("")
        (d / "trace").write_text("")
        for name, body in (("watchdog", FAKE_WATCHDOG), ("sleep", FAKE_SLEEP)):
            (d / "bin" / name).write_text(body)
            (d / "bin" / name).chmod(0o755)
        env = dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", DIR=str(d), HOLD=hold, OOS_TMP=str(d / "tmp"),
                   HOST_PATH=os.environ["PATH"], OOS_PROC=str(d / "proc"), OOS_UPTIME=str(d / "uptime"),
                   OOS_WATCHDOG_DEV=str(d / "dev"))
        # its own process group: stop() ends a held fake sleep with it, which holds the output pipes open
        self.p = subprocess.Popen(["sh", str(BIN / "oos-watchdog")], env=env, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True, start_new_session=True)
        self.addCleanup(self.stop)
        wait_for("the pid file", lambda: (d / "tmp/oos-watchdog.pid").exists())
        self.assertEqual((d / "tmp/oos-watchdog.pid").read_text().strip(), str(self.p.pid))

    # Break it catches: a cleanup that waits for the pipes while a held fake sleep (600 s) still has them open
    def stop(self):
        try:
            os.killpg(self.p.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        try:
            self.p.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            self.p.kill()
            self.p.communicate(timeout=10)
        pid = self.d / "watchdog.pid"
        if pid.exists():
            try:
                os.kill(int(pid.read_text()), signal.SIGKILL)
            except (ProcessLookupError, ValueError):
                pass

    def trace(self):
        return (self.d / "trace").read_text().splitlines()

    def sleeps(self):
        return [int(line.split()[1]) for line in self.trace() if line.startswith("sleep ")]

    def starts(self):
        return [line for line in self.trace() if line.startswith("watchdog ")]

    def pinging(self):
        size = len((self.d / "dev").read_text())
        wait_for("a ping", lambda: len((self.d / "dev").read_text()) > size)

    def watchdog_gone(self):
        pid = int((self.d / "watchdog.pid").read_text())
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        return False

    def terminate(self):
        self.p.send_signal(signal.SIGTERM)
        out, err = self.p.communicate(timeout=120)
        self.assertEqual(self.p.returncode, 0, out + err)
        # bash reports the killed BusyBox `watchdog` (on the unit that line goes into the log)
        self.assertEqual([line for line in err.splitlines() if "Killed" not in line], [])
        self.assertFalse((self.d / "tmp/oos-watchdog.pid").exists())
        wait_for("the magic close", lambda: (self.d / "dev").read_text().endswith("V"))

    def log(self):
        return (self.d / "tmp/oos-watchdog.log").read_text()

    # Break it catches: a restart without a delay (a broken device would keep the CPU busy), a delay that keeps
    # growing past 60 s, or one that stays long after a run of 600 s
    def test_backoff_doubles_up_to_60_s_and_starts_over_after_a_stable_run(self):
        self.start(["exit 1"] * 8 + ["exit 1 +700", "exit 1", "run"])
        self.pinging()
        self.assertEqual(self.sleeps(), [1, 2, 4, 8, 16, 32, 60, 60, 1, 2])
        self.assertEqual(self.starts(), ["watchdog -F -T 30 -t 5 " + str(self.d / "dev")] * 11)
        self.assertIn("watchdog exited (1) after 700 s, starting it again in 1 s", self.log())
        self.terminate()

    # Break it catches: a release with the magic close (the counter would be fed by the kernel without end, also when
    # oos-update hangs), an answer before BusyBox `watchdog` let go of the device, or a resume that waits
    def test_usr1_releases_the_device_without_the_magic_close_and_usr2_takes_it_again_at_once(self):
        self.start(["run", "run"], hold="60")
        self.pinging()
        self.p.send_signal(signal.SIGUSR1)
        wait_for("the pause", lambda: (self.d / "tmp/oos-watchdog.paused").exists())
        self.assertTrue(self.watchdog_gone(), "the device is free when the pause is answered")
        self.assertNotIn("V", (self.d / "dev").read_text())
        self.assertEqual(len(self.starts()), 1)
        self.p.send_signal(signal.SIGUSR2)
        wait_for("the second start", lambda: len(self.starts()) == 2)
        self.pinging()
        self.assertFalse((self.d / "tmp/oos-watchdog.paused").exists())
        # the pause's own wait may be ended before its fake recorded it
        self.assertEqual([s for s in self.sleeps() if s != 60], [], "no backoff after a resume")
        self.terminate()

    # Break it catches: a pause that only takes effect after the backoff sleep (up to 60 s: oos-update gives up
    # before), or a start of BusyBox `watchdog` while paused
    def test_usr1_during_the_backoff_sleep_answers_at_once(self):
        self.start(["exit 1", "run"], hold="1 60")
        wait_for("the backoff", lambda: self.sleeps() == [1])
        signal_until(self.p, signal.SIGUSR1, "the pause", lambda: (self.d / "tmp/oos-watchdog.paused").exists())
        self.assertEqual(len(self.starts()), 1)
        self.p.send_signal(signal.SIGUSR2)
        wait_for("the second start", lambda: len(self.starts()) == 2)
        self.pinging()
        self.assertEqual([s for s in self.sleeps() if s != 60], [1])
        self.terminate()

    # Break it catches: a kicker that stays paused for ever when oos-update died without giving the device back
    def test_a_pause_without_resume_ends_after_60_s(self):
        self.start(["run", "run"])
        self.pinging()
        self.p.send_signal(signal.SIGUSR1)
        wait_for("the second start", lambda: len(self.starts()) == 2)
        self.pinging()
        self.assertIn("no resume in 60 s", self.log())
        self.assertEqual(self.sleeps(), [60])
        self.terminate()

    # Break it catches: a SIGUSR2 that is ignored once the 60 s limit ended the pause, while oos-update still held the
    # device: the kicker would sit out its backoff sleep and the watchdog could expire before it opens the device
    def test_usr2_during_the_backoff_after_the_pause_limit_opens_at_once(self):
        self.start(["run", "exit 1", "run"], hold="1")
        self.pinging()
        self.p.send_signal(signal.SIGUSR1)
        wait_for("the backoff after the failed open", lambda: self.sleeps() == [60, 1])
        self.assertIn("no resume in 60 s", self.log())
        self.p.send_signal(signal.SIGUSR2)
        wait_for("the third start", lambda: len(self.starts()) == 3)
        self.pinging()
        self.assertEqual(self.sleeps(), [60, 1])
        self.terminate()

    # Break it catches: a growing delay while oos-update may still hold the device after a pause (2, 4, 8 s and more
    # between two tries, so the device could stay unpinged past the watchdog's 30 s), or quick tries without an end
    def test_a_failed_open_after_a_pause_is_retried_every_second_for_60_s(self):
        self.start(["run", "exit 1", "exit 1", "exit 1 +61", "exit 1", "run"])
        self.pinging()
        self.p.send_signal(signal.SIGUSR1)
        wait_for("the sixth start", lambda: len(self.starts()) == 6)
        self.pinging()
        self.assertEqual(self.sleeps(), [60, 1, 1, 1, 2])
        self.terminate()


def record(up, kind="Panic"):
    return f"{kind}#1 Part1\n<6>[    0.000000] Booting Linux\n<0>[  {up}.250000] Kernel panic - not syncing: test\n"


class PanicCount(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.d = d = Path(directory.name)
        for sub in ("bin", "oos", "pstore", "proc"):
            (d / sub).mkdir()
        (d / "boot_id").write_text("1b2c3d4e-0000-4000-8000-00000000000a\n")
        self.mounts()
        # sync is the real one's flush of the whole computer, which takes as long as the load on it
        fakes = {"mount": 'echo "mount $*" >> "$DIR/trace"', "sync": "exit 0",
                 "mv": '[ -z "$FAIL_MV" ] || exit 1\nPATH=$HOST_PATH\nexec mv "$@"'}
        if not shutil.which("timeout"):
            fakes["timeout"] = 'shift\nexec "$@"'
        for name, body in fakes.items():
            (d / "bin" / name).write_text("#!/bin/sh\n" + body + "\n")
            (d / "bin" / name).chmod(0o755)

    def mounts(self, rw=True, pstore=True):
        d = self.d
        text = f"/dev/mmcblk0p1 {d}/oos ext4 {'rw' if rw else 'ro'},noatime 0 0\n"
        if pstore:
            text += f"pstore {d}/pstore pstore rw,relatime 0 0\n"
        (d / "proc/mounts").write_text(text)

    def run_count(self, records=None, **env):
        d = self.d
        if records is not None:
            for f in (d / "pstore").iterdir():
                f.unlink()
            for name, text in records.items():
                (d / "pstore" / name).write_text(text)
        e = dict(os.environ, PATH=f"{d}/bin:{os.environ['PATH']}", DIR=str(d), HOST_PATH=os.environ["PATH"],
                 OOS_PROC=str(d / "proc"),
                 OOS_DATA=str(d / "oos"), OOS_PSTORE=str(d / "pstore"), OOS_BOOT_ID=str(d / "boot_id"), **env)
        r = subprocess.run(["sh", str(BIN / "oos-panic-count")], env=e, capture_output=True, text=True, timeout=120)
        self.assertEqual(r.stderr, "")
        return r.returncode, r.stdout.strip()

    def counter(self):
        f = self.d / "oos/panic-restarts"
        return f.read_text().split("\n") if f.exists() else None

    def chain(self):
        return [line.split()[1] for line in self.counter() or [] if line.startswith("chain ")]

    def test_without_a_writable_data_partition_it_says_no(self):
        self.mounts(rw=False)
        self.assertEqual(self.run_count({}), (1, f"Off: no writable {self.d}/oos to count panics"))
        self.assertIsNone(self.counter())

    # Break it catches: a counter written at every start, or an Oops record taken for a panic
    def test_a_start_without_a_panic_writes_nothing(self):
        self.assertEqual(self.run_count({}), (0, ""))
        self.assertEqual(self.run_count({"dmesg-ramoops-0": record(50, "Oops")}), (0, ""))
        self.assertIsNone(self.counter())
        self.assertFalse((self.d / "trace").exists(), "pstore is mounted already")

    def test_pstore_is_mounted_when_it_is_not(self):
        self.mounts(pstore=False)
        self.run_count({})
        self.assertEqual((self.d / "trace").read_text(), f"mount -t pstore pstore {self.d}/pstore\n")

    # Break it catches: a record that pstore keeps counted again at every start, or a chain that a start without a
    # new panic does not end
    def test_a_record_counts_once_and_a_start_without_a_new_one_ends_the_chain(self):
        self.assertEqual(self.run_count({"dmesg-ramoops-0": record(50)}), (0, ""))
        lines = self.counter()
        self.assertEqual(len(lines), 3)
        self.assertRegex(lines[0], r"^seen [0-9a-f]{32}$")
        self.assertEqual(lines[1:], ["chain 50 1b2c3d4e-0000-4000-8000-00000000000a", ""])
        self.assertEqual(self.run_count(), (0, ""))
        self.assertEqual(self.counter(), [lines[0], ""])
        before = (self.d / "oos/panic-restarts").stat().st_mtime_ns
        self.assertEqual(self.run_count(), (0, ""))
        self.assertEqual((self.d / "oos/panic-restarts").stat().st_mtime_ns, before, "nothing to write")

    # Break it catches: an endless restart loop, or a stop that outlasts the owner's power cycle
    def test_three_panics_within_10_minutes_switch_restart_off_once(self):
        for up, expected in ((50, 0), (60, 0)):
            self.assertEqual(self.run_count({"dmesg-ramoops-0": record(up)})[0], expected)
        self.assertEqual(self.chain(), ["50", "60"])
        self.assertEqual(self.run_count({"dmesg-ramoops-0": record(70)}),
                         (1, "Off: 3 panic restarts within 150 s; the next panic halts"))
        self.assertEqual(self.chain(), [])
        self.assertEqual(len([s for s in self.counter() if s.startswith("seen ")]), 3)
        # that start halted at its panic; after the power cycle the count begins again
        self.assertEqual(self.run_count({"dmesg-ramoops-0": record(80)}), (0, ""))
        self.assertEqual(self.chain(), ["80"])

    def test_panics_further_apart_keep_restarting(self):
        for up in (400, 400, 400):
            self.assertEqual(self.run_count({"dmesg-ramoops-0": record(up) + str(len(self.chain()))}), (0, ""))
        self.assertEqual(self.chain(), ["400", "400", "400"])
        # the last three: 410 s and 40 s between them
        self.assertEqual(self.run_count({"dmesg-ramoops-0": record(30)})[0], 1)

    # Break it catches: a restart allowed although the count could not be kept
    def test_a_counter_that_cannot_be_written_says_no(self):
        self.assertEqual(self.run_count({"dmesg-ramoops-0": record(50)}, FAIL_MV="1"),
                         (1, f"Off: {self.d}/oos/panic-restarts not written"))
        self.assertIsNone(self.counter())
        self.assertFalse((self.d / "oos/panic-restarts.new").exists())


if __name__ == "__main__":
    unittest.main()
