# Copyright (C) 2026 OOS contributors
# SPDX-License-Identifier: GPL-2.0-or-later
"""tools/image-manifest.py: an initramfs of two archives one after the other (each its own gzip member, NUL padding
between them, as an image with the GPU helper's archive appended has it) lists the files of both, a name the second
archive has again with the second one's content; one archive alone as before. No network, no build."""
import gzip
import hashlib
import importlib.util
import os
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("image_manifest", ROOT / "tools/image-manifest.py")
manifest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(manifest)


def newc(entries):
    """A newc archive of (name, mode, body) and its trailer, padded to 512 bytes as gen_init_cpio pads it."""
    out = b""
    for ino, (name, mode, body) in enumerate(entries + [("TRAILER!!!", 0, b"")], 1):
        n = name.encode() + b"\0"
        fields = [ino, mode, 0, 0, 1, 0, len(body), 0, 0, 0, 0, len(n), 0]
        out += b"070701" + b"".join(b"%08X" % f for f in fields) + n
        out += b"\0" * (-len(out) % 4) + body
        out += b"\0" * (-len(out) % 4)
    return out + b"\0" * (-len(out) % 512)


class TwoArchives(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        d = Path(self.dir.name)
        (d / "Image").write_bytes(b"kernel")
        (d / "board.dtb").write_bytes(b"dtb")
        self.paths = [str(d / "Image"), str(d / "board.dtb"), str(d / "initramfs.cpio.gz")]

    def tearDown(self):
        self.dir.cleanup()

    def write(self, *archives):
        with open(self.paths[2], "wb") as f:
            for a in archives:
                f.write(gzip.compress(a, mtime=0))

    def test_both_archives_are_listed(self):
        main = newc([("bin", 0o40755, b""), ("bin/oos-ui", 0o100755, b"ui"), ("etc/x", 0o100644, b"old")])
        gpu = newc([("bin", 0o40755, b""), ("bin/oos-gpu", 0o100755, b"gpu"), ("etc/x", 0o100600, b"new"),
                    ("lib/l", 0o120777, b"libgbm.so")])
        self.write(main, gpu)
        lines = manifest.manifest(*self.paths)
        sha = lambda b: hashlib.sha256(b).hexdigest()
        self.assertIn(f"{sha(b'ui')}  0755  initramfs/bin/oos-ui", lines)
        self.assertIn(f"{sha(b'gpu')}  0755  initramfs/bin/oos-gpu", lines)
        self.assertIn(f"{sha(b'new')}  0600  initramfs/etc/x", lines)
        self.assertNotIn(f"{sha(b'old')}  0644  initramfs/etc/x", lines)
        self.assertIn("-> libgbm.so  0777  initramfs/lib/l", lines)
        self.assertEqual(sum(l.endswith("initramfs/bin") for l in lines), 1)
        self.assertIn(f"{sha(b'kernel')}  kernel/Image", lines)

    def test_one_archive_as_before(self):
        self.write(newc([("bin/oos-ui", 0o100755, b"ui"), ("etc/oos-build", 0o100644, b"time")]))
        lines = manifest.manifest(*self.paths)
        self.assertEqual(len(lines), 3)
        self.assertTrue(any(l.endswith("  initramfs/bin/oos-ui") for l in lines))
        self.assertFalse(any("oos-build" in l for l in lines))


if __name__ == "__main__":
    unittest.main()
