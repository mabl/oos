# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
"""Exercise the pinned source cache through dep_fetch with a local curl stand-in."""
import hashlib
import io
import os
import select
import signal
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
URL = "https://example.invalid/source.tar"
HANG_GUARD = 60

FAKE_CURL = r"""#!/bin/sh
set -eu
if ! { [ "$#" -eq 8 ] && [ "$1" = -fsSL ] &&
       [ "$2" = --connect-timeout ] && [ "$3" = 20 ] &&
       [ "$4" = --max-time ] && [ "$5" = 900 ] &&
       [ "$6" = -o ] && [ "$8" = "$FETCH_URL" ]; }; then
    printf '%s\n' 'unexpected downloader arguments' >&2
    exit 99
fi
stage=$7
[ ! -e "$stage" ] || { printf '%s\n' 'staged file was not removed' >&2; exit 99; }
printf '%s\n' call >> "$FETCH_CALLS"
case $FETCH_MODE in
    fail|paused-fail)
        printf 'partial' > "$stage"
        if [ "$FETCH_MODE" = paused-fail ] && [ "$(wc -l < "$FETCH_CALLS")" -eq 1 ]; then
            printf '%s\n' 'transfer paused' >&2
            read -r release
        fi
        exit 18 ;;
    timeout|timeout-once)
        if [ "$FETCH_MODE" = timeout ] || [ "$(wc -l < "$FETCH_CALLS")" -eq 1 ]; then
            printf 'partial' > "$stage"
            printf '%s\n' 'curl: (28) Operation timed out' >&2
            exit 28
        fi ;;
    corrupt)
        printf 'wrong bytes' > "$stage"
        exit 0 ;;
esac
cp "$FETCH_ARCHIVE" "$stage"
"""

# tools/lib/portable.sh hands the tool the file on stdin, so the stand-in knows the file by its content; fd 4 is the
# test's stdin, which releases the pause
PAUSING_SHA256SUM = r"""#!/bin/sh
set -eu
data=$(mktemp)
trap 'rm -f "$data"' 0
cat > "$data"
PATH=$HOST_PATH
sum=$(sha256sum < "$data" 2>/dev/null || shasum -a 256 < "$data")
if [ "$(cat "$data")" = "$FETCH_PAUSE_CONTENT" ]; then
    printf '%s\n' 'checksum paused' >&3
    read -r release <&4
fi
printf '%s\n' "$sum"
"""


class DepFetch(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.cache = self.work / "source cache"
        self.published = self.cache / "source.tar"
        archive = self.work / "fixture.tar"
        payload = b"synthetic source\n"
        with tarfile.open(archive, "w") as tar:
            info = tarfile.TarInfo("source.txt")
            info.size = len(payload)
            tar.addfile(info, io.BytesIO(payload))
        self.archive = archive.read_bytes()
        lock = self.work / "deps.lock"
        lock.write_text(f"source 1 {hashlib.sha256(self.archive).hexdigest()} {URL}\n")
        curl = self.work / "curl"
        curl.write_text(FAKE_CURL)
        curl.chmod(0o755)
        self.env = dict(os.environ, PATH=f"{self.work}:{os.environ['PATH']}", DEPS_LOCK=str(lock),
                        FETCH_URL=URL, FETCH_ARCHIVE=str(archive))
        self.command = ["sh", "-eu", "-c", 'exec 3>&2 4<&0; . "$1"; . "$2"; dep_fetch source "$3"', "sh",
                        str(ROOT / "tools/lib/portable.sh"), str(ROOT / "rootfs/deps.sh"), str(self.cache)]

    def fetch_env(self, mode, calls):
        return dict(self.env, FETCH_MODE=mode, FETCH_CALLS=str(self.work / calls))

    def fetch(self, mode, calls="calls"):
        return subprocess.run(self.command, env=self.fetch_env(mode, calls), capture_output=True, text=True,
                              timeout=HANG_GUARD)

    def start_paused(self, env, message):
        process = subprocess.Popen(self.command, env=env,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   text=True, start_new_session=True)
        self.addCleanup(self.reap, process)
        ready, _, _ = select.select([process.stderr], [], [], HANG_GUARD)
        self.assertTrue(ready, "child did not report readiness")
        self.assertEqual(process.stderr.readline(), message + "\n")
        return process

    def start_paused_transfer(self):
        return self.start_paused(self.fetch_env("paused-fail", "paused"), "transfer paused")

    @staticmethod
    def reap(process):
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
        process.communicate(timeout=HANG_GUARD)

    def assert_published(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, f"{self.published}\n")
        self.assertEqual(self.published.read_bytes(), self.archive)
        self.assertEqual(list(self.cache.iterdir()), [self.published])

    def assert_failed(self, result, reason):
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertIn(reason, result.stderr)

    def calls(self, log="calls"):
        path = self.work / log
        return path.read_text().splitlines() if path.exists() else []

    def assert_timeout_diagnostics(self, result, timeouts):
        self.assertEqual(result.stderr, "".join(
            f"curl: (28) Operation timed out\ndownload failed: {URL} (attempt {attempt} of 3)\n"
            for attempt in range(1, timeouts + 1)
        ))

    def test_retries_a_timed_out_transfer(self):
        result = self.fetch("timeout-once")
        self.assert_published(result)
        self.assert_timeout_diagnostics(result, 1)
        self.assertEqual(self.calls(), ["call"] * 2)

    def test_three_timeouts_leave_cache_empty_for_a_later_build(self):
        result = self.fetch("timeout")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assert_timeout_diagnostics(result, 3)
        self.assertEqual(self.calls(), ["call"] * 3)
        self.assertEqual(list(self.cache.iterdir()), [])
        self.assert_published(self.fetch("success", "recovery"))

    def test_digest_mismatch_stops_without_retrying_or_publishing(self):
        result = self.fetch("corrupt")
        self.assert_failed(result, "wrong checksum:")
        self.assertEqual(self.calls(), ["call"])
        self.assertEqual(list(self.cache.iterdir()), [])
        self.assert_published(self.fetch("success", "recovery"))

    def test_existing_cache_is_verified_without_downloading(self):
        self.cache.mkdir()
        self.published.write_bytes(self.archive)
        self.assert_published(self.fetch("fail"))
        self.assertEqual(self.calls(), [])

    def test_bad_cache_is_replaced_only_after_a_verified_download(self):
        self.cache.mkdir()
        self.published.write_bytes(b"bad cache")
        self.assert_failed(self.fetch("corrupt"), "wrong checksum:")
        self.assertEqual(self.calls(), ["call"])
        self.assertEqual(self.published.read_bytes(), b"bad cache")
        self.assertEqual(list(self.cache.iterdir()), [self.published])
        self.assert_published(self.fetch("success", "recovery"))

    def test_stale_checksum_cannot_remove_a_verified_replacement(self):
        self.cache.mkdir()
        self.published.write_bytes(b"bad cache")
        sha256sum = self.work / "sha256sum"
        sha256sum.write_text(PAUSING_SHA256SUM)
        sha256sum.chmod(0o755)
        env = dict(self.fetch_env("fail", "calls"), FETCH_PAUSE_CONTENT="bad cache", HOST_PATH=os.environ["PATH"])
        process = self.start_paused(env, "checksum paused")
        replacement = self.work / "verified.tar"
        replacement.write_bytes(self.archive)
        replacement.replace(self.published)
        stdout, stderr = process.communicate("release\n", timeout=HANG_GUARD)
        self.assertEqual(self.published.read_bytes(), self.archive)
        self.assertEqual(list(self.cache.iterdir()), [self.published])
        self.assertEqual(stdout, "")
        self.assertIn("download failed:", stderr)
        self.assertNotEqual(process.returncode, 0)
        self.assertEqual(self.calls(), ["call"] * 3)

    def test_failed_transfer_preserves_concurrent_publication(self):
        process = self.start_paused_transfer()
        self.assertFalse(self.published.exists())
        result = self.fetch("success")
        self.assertEqual(result.returncode, 0, result.stderr)
        stdout, stderr = process.communicate("release\n", timeout=HANG_GUARD)
        self.assertEqual(stdout, "")
        self.assertIn("download failed:", stderr)
        self.assertNotEqual(process.returncode, 0)
        self.assert_published(result)

    def test_interrupted_transfer_leaves_cache_empty_for_a_later_build(self):
        process = self.start_paused_transfer()
        os.killpg(process.pid, signal.SIGTERM)
        stdout, _ = process.communicate(timeout=HANG_GUARD)
        self.assertNotEqual(process.returncode, 0)
        self.assertEqual(stdout, "")
        self.assertEqual(list(self.cache.iterdir()), [])
        self.assert_published(self.fetch("success", "recovery"))


if __name__ == "__main__":
    unittest.main()
