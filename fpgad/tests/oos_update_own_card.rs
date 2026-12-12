// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `oos-update` on a card of our own (the board file says `OOS_BOOT_BACKEND=uboot`): it holds OOS only, which U-Boot
//! starts at every power-on, so the commands of the stock card's boot selection promise nothing of stock there and
//! read no boot magic. `status` says what starts, `mode` has no mode to set and `disarm` writes nothing.

use oos_hal::update::card::{BOOT_LBA, OOSDATA_LBA, PARM_LBA, SECTOR};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("oos-update-own-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str, b: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }
    /// A sparse card file with these bytes at these LBAs.
    fn card(&self, name: &str, at: &[(u64, &[u8])]) -> PathBuf {
        let p = self.0.join(name);
        let mut f = std::fs::File::create(&p).unwrap();
        f.set_len((OOSDATA_LBA + 0x8000) * SECTOR).unwrap();
        for (lba, b) in at {
            f.seek(SeekFrom::Start(lba * SECTOR)).unwrap();
            f.write_all(b).unwrap();
        }
        p
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(board: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oos-update")).args(args).env("OOS_BOARD_FILE", board).output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

const PARM: &[u8] = b"PARM\0\0\0\0CMDLINE:mtdparts=rk29xxnand:0x00002000@0x00006000(misc),0x00010000@0x0001C000(boot),0x00020000@0x0002C000(recovery),0x00038000@0x0004C000(backup)\n";

/// Break it catches: `status` on a card of our own reading the stock card's `boot` sector, which is no region there,
/// and saying the next power-on starts stock Android (or anything but OOS) from whatever those bytes hold.
#[test]
fn status_says_what_starts_without_reading_a_boot_magic() {
    let d = Dir::new("status");
    let uboot = d.file("uboot-board", b"OOS_BOOT_BACKEND=uboot\n");
    let stock = d.file("stock-board", b"OOS_BOOT_BACKEND=stock-recovery\n");
    let state = d.0.join("oos/update/state");
    let st = state.to_str().unwrap();
    for (bytes, name) in [(&b"KRNL"[..], "krnl"), (b"OOSK", "oosk"), (b"\xde\xad\xbe\xef", "other")] {
        let card = d.card(name, &[(PARM_LBA, PARM), (BOOT_LBA, bytes)]);
        let c = card.to_str().unwrap();
        let o = run(&uboot, &["status", "--quick", "--card", c, "--state", st]);
        let t = text(&o);
        assert!(o.status.success(), "{}", t);
        assert!(t.contains("card of our own, U-Boot (next power-on: OOS;"), "{}", t);
        assert!(!t.contains("boot magic") && !t.contains("stock Android"), "{}", t);
        assert!(t.contains("mode         none: a card of our own holds no stock system"), "{}", t);
        // the stock card reads its magic as before
        let o = run(&stock, &["status", "--quick", "--card", c, "--state", st]);
        let t = text(&o);
        let want = match name {
            "krnl" => "boot magic   KRNL (next power-on: stock Android)",
            "oosk" => "boot magic   OOSK (next power-on: OOS)",
            _ => "(unexpected)",
        };
        assert!(t.contains(want) && t.contains("mode         oneshot"), "{}", t);
    }
}

/// Break it catches: `mode oneshot` taken on a card of our own and reported as "the power-on after an OOS start boots
/// stock", and `disarm` reporting "next boot: stock", where nothing but OOS can start; or either writing the card.
#[test]
fn mode_and_disarm_promise_no_stock_on_a_card_of_our_own() {
    let d = Dir::new("mode");
    let uboot = d.file("uboot-board", b"OOS_BOOT_BACKEND=uboot\n");
    let card = d.card("card", &[(BOOT_LBA, b"OOSK")]);
    let before = std::fs::read(&card).unwrap();
    let state = d.0.join("oos/update/state");
    let (c, st) = (card.to_str().unwrap(), state.to_str().unwrap());

    let o = run(&uboot, &["mode", "--card", c, "--state", st]);
    assert!(o.status.success() && text(&o).contains("mode none: a card of our own"), "{}", text(&o));
    for m in ["oneshot", "persist"] {
        let o = run(&uboot, &["mode", m, "--card", c, "--state", st]);
        assert!(!o.status.success() && text(&o).contains("no boot mode on this card"), "{}", text(&o));
        assert!(!text(&o).contains("boots stock"), "{}", text(&o));
    }
    assert!(!state.exists(), "no mode stored");
    let o = run(&uboot, &["disarm", "--card", c]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("nothing to disarm") && !text(&o).contains("next boot: stock"), "{}", text(&o));
    assert!(std::fs::read(&card).unwrap() == before, "the card is unchanged");
}
