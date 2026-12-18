#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""card-install.py: put an OOS boot image into the `recovery` partition of a DHO800/DHO900 boot card
(card in the Mac's reader as /dev/rdiskN, or a card image file), and optionally arm the boot command.

    card-install.py install TARGET --image boot/out/oos-dev.img [--arm]    dry run: checks and prints the plan
    card-install.py restore TARGET --backup FILE                            dry run: puts a saved recovery back
    add --execute to write. Before the first write the current `recovery` partition is saved to
    backups/recovery-<date>.bin in this repository (refuses to continue if that fails).

Checks before anything is written:
  - the PARM table has the stock layout: every mark of OOS_PARM_MARKS in the board file (boardconf.check_parm)
  - the image is an ANDROID! boot image whose Rockchip id holds (oos-bootimg.py) and fits the partition
  - the current recovery content is a Rockchip KRNL ramdisk, an ANDROID! image, or a saved OOS image
--arm selects OOS through the four boot selector bytes (switch.py); misc is never written.
"""
import argparse, datetime, hashlib, importlib.util, os, sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import boardconf
import switch
from cardio import open_card, write_checked

SECTOR = 512
BOARD = boardconf.load()
PARM_LBA = int(BOARD["OOS_PARM_LBA"])
RECOVERY_LBA, RECOVERY_SECTORS = int(BOARD["OOS_RECOVERY_LBA"]), int(BOARD["OOS_IMAGE_SECTORS"])
BOOT_LBA, BOOT_SECTORS = int(BOARD["OOS_BOOT_LBA"]), int(BOARD["OOS_BOOT_SECTORS"])
BACKUP_LBA = int(BOARD["OOS_BACKUP_LBA"])


def read(f, lba, n):
    f.seek(lba * SECTOR)
    out = b""
    while len(out) < n * SECTOR:
        c = f.read(min(n * SECTOR - len(out), 4 << 20))
        if not c:
            break
        out += c
    return out


def check_parm(f):
    missing = boardconf.check_parm(read(f, PARM_LBA, 2), BOARD)
    if missing:
        sys.exit(f"partition table at LBA {PARM_LBA} is not the stock layout of this board "
                 f"(missing {', '.join(missing)}); refusing")
    print("PARM table: stock layout (" + ", ".join(BOARD["OOS_PARM_MARKS"].split()) + ")")


def kind(blob):
    if blob[:4] == b"KRNL":
        return "Rockchip KRNL image (stock recovery ramdisk)"
    if blob[:8] == b"ANDROID!":
        name = blob[48:64].split(b"\0")[0].decode("latin1")
        return f"ANDROID! boot image, name {name!r}"
    if blob.count(0) == len(blob):
        return "zeros"
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("action", choices=["install", "restore"])
    ap.add_argument("target")
    ap.add_argument("--image")
    ap.add_argument("--backup")
    ap.add_argument("--arm", action="store_true")
    ap.add_argument("--fallback-stock", action="store_true",
                    help="copy `boot` (stock Android ramdisk) into the first 32 MiB of an EMPTY `backup`, so a rejected recovery image falls back to Android")
    ap.add_argument("--execute", action="store_true")
    ap.add_argument("--backup-dir", default=os.path.join(HERE, "..", "backups"))
    a = ap.parse_args()
    spec = importlib.util.spec_from_file_location("oosbootimg", os.path.join(HERE, "oos-bootimg.py"))
    bi = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(bi)

    src = a.image if a.action == "install" else a.backup
    if not src:
        sys.exit("give --image (install) or --backup (restore)")
    with open(src, "rb") as f:
        data = f.read()
    if a.action == "install":
        f_, k, r, s = bi.parts(data)
        if data[bi.ID_OFFSET:bi.ID_OFFSET + 32] != bi.image_id(data[:bi.PAGE], k, r, s):
            sys.exit(f"{src}: Rockchip id does not hold; the loader would refuse it")
        print(f"image {src}: {len(data)} bytes, id ok, sha256 {hashlib.sha256(data).hexdigest()[:16]}")
    if len(data) > RECOVERY_SECTORS * SECTOR:
        sys.exit("does not fit `recovery` (64 MiB)")

    with open_card(a.target, "r+b" if a.execute else "rb") as f:
        install_or_restore(f, a, data)


def install_or_restore(f, a, data):
    check_parm(f)
    cur = read(f, RECOVERY_LBA, RECOVERY_SECTORS)
    stock_boot = read(f, BOOT_LBA, BOOT_SECTORS) if a.fallback_stock else None
    backup_head = read(f, BACKUP_LBA, BOOT_SECTORS) if a.fallback_stock else None
    # a card (or image) that ends early reads short: what was not read is neither checked nor saved
    for name, blob, sectors in (("recovery", cur, RECOVERY_SECTORS), ("boot", stock_boot, BOOT_SECTORS),
                                ("backup", backup_head, BOOT_SECTORS)):
        if blob is not None and len(blob) != sectors * SECTOR:
            sys.exit(f"could read only {len(blob)} of the {sectors * SECTOR} bytes of `{name}`: the card is smaller "
                     "than the stock layout (a truncated image?); nothing written")
    what = kind(cur[:4096])
    print(f"recovery now: {what or 'UNKNOWN content'}")
    if what is None:
        sys.exit("unexpected content in recovery; refusing (inspect it with tools/sdcard-layout.py)")
    plan = [f"write {len(data)} bytes to LBA {RECOVERY_LBA} (recovery)"]
    if a.fallback_stock:
        # OOS selected: `boot` differs from the copy only in its magic
        if stock_boot[:4] == b"OOSK" and backup_head[:4] == b"KRNL" and backup_head[4:] == stock_boot[4:]:
            print("backup already holds a copy of boot")
            a.fallback_stock = False
        elif stock_boot[:4] != b"KRNL":
            sys.exit("`boot` does not hold a KRNL image; --fallback-stock refused")
        elif backup_head == stock_boot:
            print("backup already holds a copy of boot")
            a.fallback_stock = False
        elif backup_head.count(0) != len(backup_head):
            sys.exit("`backup` is not empty; --fallback-stock refused (inspect it first)")
        else:
            plan.append(f"copy boot (32 MiB, stock Android ramdisk) to LBA {BACKUP_LBA} (backup), fallback if recovery is rejected")
    if a.arm:
        plan.append("select OOS through the four boot selector bytes")
    for p in plan:
        print("plan:", p)
    if not a.execute:
        print("dry run: add --execute to write" + ("" if a.arm else "; OOS is selected afterwards with boot/switch.py "
                                                    "oos (or here with --arm)"))
        return

    bdir = a.backup_dir
    os.makedirs(bdir, exist_ok=True)
    # a new file, never one saved before (two runs in the same second): that one may be the only stock recovery
    stamp = f"{datetime.datetime.now():%Y%m%d-%H%M%S}"
    for i in range(1, 100):
        bfile = os.path.join(bdir, f"recovery-{stamp}{'' if i == 1 else f'-{i}'}.bin")
        try:
            o = open(bfile, "xb")
            break
        except FileExistsError:
            continue
    else:
        sys.exit(f"no free name for the backup of recovery in {bdir}; nothing written")
    with o:
        o.write(cur)
    with open(bfile, "rb") as saved:
        if hashlib.sha256(saved.read()).digest() != hashlib.sha256(cur).digest():
            sys.exit("backup of recovery failed; nothing written")
    print(f"saved current recovery to {os.path.abspath(bfile)}")

    padded = data + bytes(-len(data) % SECTOR)
    try:
        write_checked(f, "recovery", RECOVERY_LBA * SECTOR, padded, BOARD)
    except (OSError, ValueError) as e:
        sys.exit(f"recovery write failed: {e}; restore with: card-install.py restore TARGET --backup {bfile}")
    print("recovery written and verified")
    if a.fallback_stock:
        try:
            write_checked(f, "fallback", BACKUP_LBA * SECTOR, stock_boot, BOARD)
        except (OSError, ValueError) as e:
            sys.exit(f"backup write failed (recovery is verified): {e}; "
                     f"restore recovery with: card-install.py restore TARGET --backup {bfile}")
        print("backup: stock boot copy written and verified")
    if a.arm:
        sys.stdout.flush()
        try:
            switch.select_boot(f, "oos", execute=True)
        except (OSError, ValueError, SystemExit) as e:
            print(e, file=sys.stderr)
            sys.exit("OOS selection failed (exit 1); recovery is already written and verified")
    else:
        # written is not selected: without this step the scope starts the stock system as before
        print(f"OOS is not selected yet: the scope still starts the stock system. Select it with\n"
              f"  sudo python3 boot/switch.py oos {a.target} --execute\n"
              f"or with --arm (wiki/Installation.md, step 4)")


if __name__ == "__main__":
    main()
