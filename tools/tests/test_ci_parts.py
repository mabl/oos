# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""tools/ci-parts.sh: which parts of CI a set of changed files reaches. No network, no build; needs sh."""
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def parts(*files, all_parts=False):
    args = ["sh", str(ROOT / "tools/ci-parts.sh")] + (["--all"] if all_parts else [])
    out = subprocess.run(args, input="".join(f + "\n" for f in files), capture_output=True, text=True, check=True)
    lines = dict(line.split("=", 1) for line in out.stdout.splitlines())
    layers = " ".join(entry["layers"] for entry in json.loads(lines["matrix"]))
    return set(layers.split()), lines["compare"] == "true"


def scope(*files):
    out = subprocess.run(["sh", str(ROOT / "tools/ci-parts.sh")], input="".join(f + "\n" for f in files),
                         capture_output=True, text=True, check=True)
    return dict(line.split("=", 1) for line in out.stdout.splitlines())["scope"] == "true"


def gpu(*files, all_parts=False):
    args = ["sh", str(ROOT / "tools/ci-parts.sh")] + (["--all"] if all_parts else [])
    out = subprocess.run(args, input="".join(f + "\n" for f in files), capture_output=True, text=True, check=True)
    return dict(line.split("=", 1) for line in out.stdout.splitlines())["gpu"] == "true"


EVERYTHING = {"test:hal", "test:ui", "fmt", "test:dsp", "test:fpgad", "target", "clippy"}
UI = {"test:ui", "fmt", "target", "clippy"}


class Parts(unittest.TestCase):
    def test_everything(self):
        self.assertEqual(parts(all_parts=True), (EVERYTHING, True))
        for f in (".github/workflows/ci.yml", "tools/check.sh", "tools/ci-parts.sh", "rustfmt.toml",
                  "a-file-nobody-knows"):
            self.assertEqual(parts(f), (EVERYTHING, True), f)

    def test_what_depends_on_what(self):
        self.assertEqual(parts("hal/src/dho/seq.rs"), (EVERYTHING - {"test:dsp"}, True), "hal reaches ui and fpgad")
        self.assertEqual(parts("keys/update.pub"), parts("hal/src/lib.rs"), "keys/ is compiled into hal")
        self.assertEqual(parts("dsp/src/fft.rs"), (UI | {"test:dsp"}, True), "dsp reaches ui")
        self.assertEqual(parts("ui/src/scpi.rs"), (UI, True))
        self.assertEqual(parts("ui/Cargo.toml"), (UI, True), "the manifest reaches what ui reaches")
        self.assertEqual(parts("fpgad/src/main.rs"), ({"fmt", "test:fpgad", "target", "clippy"}, True),
                         "fpgad reaches nothing")

    def test_what_reaches_less(self):
        self.assertEqual(parts("rootfs/init"), ({"test:hal"}, False), "read by the tests of hal, built into nothing")
        self.assertEqual(parts("tools/compare-base.sh"), (set(), True), "only the comparison")
        for f in ("docs/scpi.md", "wiki/Home.md", "README.md", "tools/scout.py", "tools/tests/test_x.py",
                  ".github/workflows/image.yml", "gpu/oos-gpu.c", "boot/build-dev-image.sh", "kernel/config"):
            self.assertEqual(parts(f), (set(), False), f)

    def test_the_gpu_helper_has_its_own_job(self):
        self.assertTrue(gpu(all_parts=True), "a push to main")
        for f in ("gpu/oos-gpu.c", "gpu/test-host.sh", ".github/workflows/ci.yml", "tools/ci-parts.sh",
                  "tools/lib/docker.sh", "tools/lib/portable.sh", "ui/src/gpu.rs", "ui/tests/scpi.txt",
                  "ui/src/board/dho/kernels.rs", "dsp/src/kernels.rs"):
            self.assertTrue(gpu(f), f)
        for f in ("ui/src/scpi.rs", "docs/scpi.md", "boot/build-dev-image.sh"):
            self.assertFalse(gpu(f), f)

    def test_the_programs_for_the_scope(self):
        for f in ("hal/src/dho/seq.rs", "hal/src/update/pkg.rs", "ui/src/board/dho/hw.rs", "fpgad/Cargo.toml", "rust-toolchain.toml"):
            self.assertTrue(scope(f), f)
        # the front panel's frames, shared by every family (`oos_hal::panelframe`), go into each family's programs
        self.assertTrue(scope("hal/src/panelframe.rs"), "the panel's frames shared by the families")
        self.assertFalse(scope("ui/src/scpi.rs", "hal/src/model.rs"), "no path a unit proves: unit passes anyway")
        self.assertFalse(scope("hal/src/dho/seq.rs", "rootfs/init"), "the image: equal programs prove too little")

    def test_together(self):
        self.assertEqual(parts("docs/scpi.md", "fpgad/src/main.rs", "dsp/src/fft.rs"),
                         (UI | {"test:dsp", "test:fpgad"}, True))


def families(root, *files, all_parts=False):
    args = ["sh", str(root / "tools/ci-parts.sh")] + (["--all"] if all_parts else [])
    out = subprocess.run(args, input="".join(f + "\n" for f in files), capture_output=True, text=True, check=True)
    return dict(line.split("=", 1) for line in out.stdout.splitlines())["families"].split()


class Families(unittest.TestCase):
    """The board families the job `check` builds for (ADR 0067): only those whose own folders a change touches."""

    def setUp(self):
        # a tree with a second family next to dho: the script and its library, the folders of rootfs/board/
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        for f in ("tools/ci-parts.sh", "tools/lib/board.sh"):
            (self.root / f).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / f, self.root / f)
        for name in ("mho", "dho"):
            (self.root / "rootfs/board" / name / "etc").mkdir(parents=True)
            (self.root / "rootfs/board" / name / "etc/oos-board").write_text(f"OOS_BOARD={name}\n")

    def tearDown(self):
        self.tmp.cleanup()

    def test_this_tree(self):
        self.assertEqual(families(ROOT, "hal/src/dho/seq.rs"), ["dho"])
        self.assertEqual(families(ROOT, all_parts=True), ["dho", "mho"])

    def test_a_family_of_its_own(self):
        for f in ("hal/src/mho/seq.rs", "ui/src/board/mho/hw.rs", "fpgad/src/mho/mod.rs",
                  "rootfs/board/mho/bin/oos-board", "tools/board/mho/plan-matrix.sh"):
            self.assertEqual(families(self.root, f), ["mho"], f)
        self.assertEqual(families(self.root, "hal/src/dho/seq.rs", "hal/src/mho/seq.rs"), ["dho", "mho"], "dho first")

    def test_neutral_code_reaches_every_family(self):
        for f in ("hal/src/target.rs", "ui/src/board/mod.rs", "ui/src/board/policy/mod.rs", "fpgad/src/main.rs",
                  "dsp/src/fft.rs", "rootfs/initramfs/etc/rcS", "hal/src/mhox/a.rs", "hal/src/panelframe.rs"):
            self.assertEqual(families(self.root, f), ["dho", "mho"], f)
        self.assertEqual(families(self.root, "hal/src/mho/seq.rs", "ui/src/scpi.rs"), ["dho", "mho"])
        self.assertEqual(families(self.root, all_parts=True), ["dho", "mho"])
        self.assertEqual(families(self.root), ["dho", "mho"], "no file: every family")


if __name__ == "__main__":
    unittest.main()
