#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""switch.py: choose what the stock Rigol loader boots on a DHO800/DHO900 card (card in the Mac reader or an image).

The stock loader (U-Boot 2014.10-RK3399, build 2024-08-29) boots `boot`; if that image fails its check it tries
`recovery` (OOS), then `backup` (a copy of the stock boot image, see card-install.py --fallback-stock).
It does NOT read the boot command in `misc` on a normal power-on (tested 2026-11-02).

    switch.py show  TARGET
    switch.py oos   TARGET [--execute]     "KRNL" at the start of `boot` (LBA 122880) -> "OOSK"
    switch.py stock TARGET [--execute]     back to "KRNL"; also re-enables a disabled fallback copy in `backup` ("BAKK" -> "KRNL")
`oos` refuses unless `recovery` holds an ANDROID! image and the start of `backup` holds a copy of the stock `boot` image
(card-install.py --fallback-stock): without it a rejected OOS image would leave the loader nothing to start.
"""
import argparse, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import boardconf
from cardio import open_card, write_checked

SECTOR = 512
BOARD = boardconf.load()
PARM_LBA, BOOT_LBA, RECOVERY_LBA, BACKUP_LBA = (int(BOARD[k]) for k in ("OOS_PARM_LBA", "OOS_BOOT_LBA", "OOS_RECOVERY_LBA", "OOS_BACKUP_LBA"))
BOOT_SECTORS = int(BOARD["OOS_BOOT_SECTORS"])


def rd(f, lba, n=1):
    f.seek(lba * SECTOR)
    return f.read(n * SECTOR)


def fallback_is_copy(f):
    """The start of `backup` holds `boot` as card-install.py --fallback-stock copies it: the whole partition, with
    `KRNL` where `boot` may already have `OOSK`."""
    boot, bak = rd(f, BOOT_LBA, BOOT_SECTORS), rd(f, BACKUP_LBA, BOOT_SECTORS)
    return (len(boot) == len(bak) == BOOT_SECTORS * SECTOR and boot[:4] in (b"KRNL", b"OOSK") and bak[:4] == b"KRNL"
            and bak[4:] == boot[4:])


def select_boot(f, action, execute):
    """Check and select the boot image on the caller's open card."""
    parm, boot, rec, bak = rd(f, PARM_LBA, 2), rd(f, BOOT_LBA), rd(f, RECOVERY_LBA), rd(f, BACKUP_LBA)
    missing = boardconf.check_parm(parm, BOARD)
    if missing:
        sys.exit(f"not a stock-layout card of this board (missing {', '.join(missing)})")
    state = {b"KRNL": "stock (boot valid)", b"OOSK": "OOS (boot disabled -> recovery)"}.get(boot[:4], f"unknown boot magic {boot[:4]!r}")
    print(f"boot: {state}; recovery: {rec[:8]!r}; backup: {bak[:4]!r}")
    if action == "show":
        return
    want = b"OOSK" if action == "oos" else b"KRNL"
    if boot[:4] not in (b"KRNL", b"OOSK"):
        sys.exit("unexpected boot content, refusing")
    if action == "oos" and rec[:8] != b"ANDROID!":
        sys.exit("refusing: recovery must hold the OOS image")
    if action == "oos":
        if not fallback_is_copy(f):
            sys.exit("refusing: the start of backup is not a copy of the stock boot image (the loader's fallback); "
                     "inspect it (tools/sdcard-layout.py); card-install.py --fallback-stock makes the copy, "
                     "into an empty backup only")
        print("backup: copy of the stock boot image")
    fix_backup = action == "stock" and bak[:4] == b"BAKK"
    if boot[:4] == want and not fix_backup:
        print("already set")
        return
    writes = []
    if boot[:4] != want:
        writes.append((BOOT_LBA, want))
    if fix_backup:
        writes.append((BACKUP_LBA, b"KRNL"))
    if not execute:
        for lba, sec in writes:
            print(f"dry run: would write {sec[:4]!r} at LBA {lba}")
        print("add --execute")
        return
    for lba, sec in writes:
        write_checked(f, "boot" if lba == BOOT_LBA else "fallback-selector", lba * SECTOR, sec, BOARD)
    print("written and verified")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("action", choices=["show", "oos", "stock"])
    ap.add_argument("target")
    ap.add_argument("--execute", action="store_true")
    a = ap.parse_args()
    mode = "r+b" if a.execute and a.action != "show" else "rb"
    with open_card(a.target, mode) as f:
        select_boot(f, a.action, a.execute)


if __name__ == "__main__":
    main()
