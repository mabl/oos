#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""build-gel.py: the update file that installs OOS from the running stock system, without opening the scope
(docs/install-usb.md).

    boot/build-gel.py        -> boot/out/DHO800_DHO900_OOS_Install.GEL
    boot/build-gel.py --package P.oosupd --tool oos-update --out DIR_OR_FILE   (other places, e.g. a package build)

From boot/out/oos-dev.oosupd and oos-update, as boot/build-dev-image.sh leaves them. The stock update takes any gzip tar
whose name ends in .GEL and holds DHO800_DHO900, unpacks it and runs its shell/do_extract.sh.
"""
import argparse, gzip, io, os, sys, tarfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import boardconf

ROOT = os.path.dirname(HERE)
BOARD = boardconf.load()
PKG = os.path.join(HERE, "out", "oos-dev.oosupd")
TOOL = os.path.join(ROOT, "fpgad", "target", "aarch64-unknown-linux-musl", "release", "oos-update")
OUT = os.path.join(HERE, "out", BOARD["OOS_GEL_STEM"] + "_Install.GEL")


def add(t, name, path, mode, stem=False):
    data = open(path, "rb").read()
    if stem:
        data = data.replace(b"@OOS_GEL_STEM@", BOARD["OOS_GEL_STEM"].encode())
    i = tarfile.TarInfo(name)
    i.size, i.mode, i.mtime = len(data), mode, int(os.path.getmtime(PKG))
    t.addfile(i, io.BytesIO(data))


def folder(t, name):
    i = tarfile.TarInfo(name)
    i.type, i.mode, i.mtime = tarfile.DIRTYPE, 0o755, int(os.path.getmtime(PKG))
    t.addfile(i)


def main():
    global PKG, TOOL, OUT
    ap = argparse.ArgumentParser(description="the stock updater's install file of an OOS update package")
    ap.add_argument("--package", default=PKG, help="the signed update package (.oosupd)")
    ap.add_argument("--tool", default=TOOL, help="oos-update for the scope (aarch64)")
    ap.add_argument("--out", default=OUT, help="output file, or a directory for the standard name")
    a = ap.parse_args()
    PKG, TOOL = a.package, a.tool
    OUT = os.path.join(a.out, os.path.basename(OUT)) if os.path.isdir(a.out) else a.out
    for p in (PKG, TOOL):
        if not os.path.exists(p):
            sys.exit(f"missing {p}: run boot/build-dev-image.sh first")
    if os.path.getmtime(TOOL) > os.path.getmtime(PKG) + 3600 or os.path.getmtime(PKG) > os.path.getmtime(TOOL) + 3600:
        print("note: oos-update and the package are more than an hour apart")
    b = io.BytesIO()
    with gzip.GzipFile(fileobj=b, mode="wb", mtime=0) as z:
        with tarfile.open(fileobj=z, mode="w", format=tarfile.GNU_FORMAT) as t:
            folder(t, "shell")
            add(t, "shell/do_extract.sh", os.path.join(HERE, "gel", "do_extract.sh"), 0o755, stem=True)
            folder(t, "oos")
            add(t, "oos/oos-update", TOOL, 0o755)
            add(t, "oos/oos.oosupd", PKG, 0o644)
    open(OUT, "wb").write(b.getvalue())
    print(f"{OUT}: {len(b.getvalue())} bytes")


if __name__ == "__main__":
    main()
