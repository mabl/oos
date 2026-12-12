// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `oos-update` and the way an image is started (`card::Backend`): `pack --backend` names it in the package's target
//! and refuses an image of the other kind, `verify` says what a package is for, and `install` and `gel-install` on a
//! card file refuse a package for the other way before anything is written. The running image's board file is given
//! by `OOS_BOARD_FILE`. `kexec-check` refuses a package whose image is of the other kind before it loads anything.

use oos_hal::update::card::{Backend, BOOT_LBA, OOSDATA_LBA, PARM_LBA, RECOVERY_LBA, SECTOR};
use oos_hal::update::hash::{sha1, sha256};
use oos_hal::update::pkg;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const KEY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../keys/community-signing.key");

/// A boot image as boot/oos-bootimg.py builds it, with an arm64 kernel and this `second` section.
fn bootimg(tag: u8, second: &[u8]) -> Vec<u8> {
    let mut kernel = vec![tag; 4096 + 512];
    kernel[0x38..0x3c].copy_from_slice(b"ARM\x64");
    bootimg_with(kernel, tag, second)
}

/// `bootimg` with an x86_64 bzImage as its kernel (the boot protocol's `HdrS`, a 64-bit entry), as a virtual
/// machine's image carries it.
fn bootimg_x86(tag: u8, second: &[u8]) -> Vec<u8> {
    let mut kernel = vec![tag; 4096 + 512];
    kernel[0x202..0x206].copy_from_slice(b"HdrS");
    kernel[0x236] = 1;
    bootimg_with(kernel, tag, second)
}

fn bootimg_with(kernel: Vec<u8>, tag: u8, second: &[u8]) -> Vec<u8> {
    let page = 2048usize;
    let ramdisk = vec![tag ^ 0x55; 1000];
    let mut h = vec![0u8; page];
    h[..8].copy_from_slice(b"ANDROID!");
    let put = |h: &mut Vec<u8>, at: usize, v: u32| h[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut h, 8, kernel.len() as u32);
    put(&mut h, 12, 0x0028_0000);
    put(&mut h, 16, ramdisk.len() as u32);
    put(&mut h, 20, 0x04bf_0000);
    put(&mut h, 24, second.len() as u32);
    put(&mut h, 36, page as u32);
    h[48..55].copy_from_slice(b"oos-cli");
    let id = sha1(&[
        &kernel,
        &(kernel.len() as u32).to_le_bytes(),
        &ramdisk,
        &(ramdisk.len() as u32).to_le_bytes(),
        second,
        &(second.len() as u32).to_le_bytes(),
        &h[32..576],
    ]);
    h[576..596].copy_from_slice(&id);
    let mut out = h;
    for s in [&kernel[..], &ramdisk[..], second] {
        out.extend_from_slice(s);
        out.resize(out.len().div_ceil(page) * page, 0);
    }
    out
}

/// `second` of an image for U-Boot (a raw device tree, its magic first) and of one for the stock loader.
fn raw_tree() -> Vec<u8> {
    let mut b = vec![0u8; 300];
    b[..4].copy_from_slice(&[0xd0, 0x0d, 0xfe, 0xed]);
    b
}

fn rsce() -> Vec<u8> {
    let mut b = vec![0u8; 300];
    b[..4].copy_from_slice(b"RSCE");
    b
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("oos-update-cli-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str, b: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, b).unwrap();
        p
    }
    /// A sparse card file with the stock PARM text and `KRNL` in `boot`.
    fn stock_card(&self) -> PathBuf {
        let p = self.0.join("card");
        let mut f = std::fs::File::create(&p).unwrap();
        f.set_len((OOSDATA_LBA + 0x8000) * SECTOR).unwrap();
        let parm = b"PARM\0\0\0\0CMDLINE:mtdparts=rk29xxnand:0x00002000@0x00006000(misc),0x00010000@0x0001C000(boot),0x00020000@0x0002C000(recovery),0x00038000@0x0004C000(backup)\n";
        for (lba, b) in [(PARM_LBA, &parm[..]), (BOOT_LBA, b"KRNL\0\x10\0\0")] {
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

fn oos_update(board_file: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oos-update")).args(args).env("OOS_BOARD_FILE", board_file).output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// SHA-256 of a whole card file, read in pieces.
fn card_sum(p: &Path) -> [u8; 32] {
    let mut f = std::fs::File::open(p).unwrap();
    let mut s = oos_hal::update::hash::Sha256::new();
    let mut b = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut b).unwrap();
        if n == 0 {
            return s.finish();
        }
        s.update(&b[..n]);
    }
}

fn pack(d: &Dir, board: &Path, img: &Path, out: &str, backend: Option<&str>) -> Output {
    let out = d.0.join(out);
    let mut a = vec!["pack", "--image", img.to_str().unwrap(), "--build", "20261128-120000 kernel 6.18", "--key", KEY];
    a.extend(["--out", out.to_str().unwrap()]);
    if let Some(b) = backend {
        a.extend(["--backend", b]);
    }
    oos_update(board, &a)
}

#[test]
fn pack_names_the_backend_and_refuses_an_image_of_the_other_kind() {
    let d = Dir::new("pack");
    let none = d.file("no-board", b"");
    let uboot_img = d.file("uboot.img", &bootimg(1, &raw_tree()));
    let stock_img = d.file("stock.img", &bootimg(2, &rsce()));

    let o = pack(&d, &none, &uboot_img, "u.oosupd", Some("uboot"));
    assert!(o.status.success(), "{}", text(&o));
    let p = std::fs::read(d.0.join("u.oosupd")).unwrap();
    assert!(p.starts_with(format!("OOS-UPDATE 1\ntarget {}\n", pkg::target(Backend::Uboot)).as_bytes()));
    // without --backend: the stock loader, the target every package had before
    let o = pack(&d, &none, &stock_img, "s.oosupd", None);
    assert!(o.status.success(), "{}", text(&o));
    let s = std::fs::read(d.0.join("s.oosupd")).unwrap();
    assert!(s.starts_with(format!("OOS-UPDATE 1\ntarget {}\n", oos_hal::target::ACTIVE.update_target).as_bytes()));

    // an image of the other kind
    let o = pack(&d, &none, &stock_img, "x.oosupd", Some("uboot"));
    assert!(!o.status.success() && text(&o).contains("U-Boot would not start it"), "{}", text(&o));
    let o = pack(&d, &none, &uboot_img, "y.oosupd", None);
    assert!(!o.status.success() && text(&o).contains("stock loader would not start it"), "{}", text(&o));
    let o = pack(&d, &none, &uboot_img, "z.oosupd", Some("u-boot"));
    assert!(!o.status.success() && text(&o).contains("stock-recovery or uboot"), "{}", text(&o));
    assert!(!d.0.join("x.oosupd").exists() && !d.0.join("y.oosupd").exists());

    // verify says what a package is for, and with --backend refuses the other
    let u = d.0.join("u.oosupd");
    let u = u.to_str().unwrap();
    let o = oos_update(&none, &["verify", u]);
    assert!(o.status.success() && text(&o).contains("started by U-Boot"), "{}", text(&o));
    let o = oos_update(&none, &["verify", u, "--backend", "uboot"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = oos_update(&none, &["verify", u, "--backend", "stock-recovery"]);
    assert!(!o.status.success() && text(&o).contains(&pkg::target(Backend::Uboot)), "{}", text(&o));
}

/// The host tools say what a package is whatever its kernel is for: a build computer has no board file, and before
/// this a host took every image for arm64 and refused a virtual machine's package. A scope's own install keeps
/// refusing a kernel of the other kind, before anything is written; an image whose board file names x86_64 takes it.
/// Break it catches: `verify` judging the kernel by the running image (arm64 without a board file), or an install
/// that takes an x86_64 kernel on the scope.
#[test]
fn verify_takes_either_kernel_and_install_only_the_running_ones() {
    let d = Dir::new("x86");
    let none = d.file("no-board", b"");
    for (name, img, backend) in [
        ("u.oosupd", bootimg_x86(3, &raw_tree()), Some("uboot")),
        ("s.oosupd", bootimg_x86(4, &rsce()), None),
        ("a.oosupd", bootimg(5, &raw_tree()), Some("uboot")),
    ] {
        let o = pack(&d, &none, &d.file(&format!("{}.img", name), &img), name, backend);
        assert!(o.status.success(), "{}: {}", name, text(&o));
        let p = d.0.join(name);
        let p = p.to_str().unwrap();
        let o = oos_update(&none, &["verify", p]);
        assert!(o.status.success() && text(&o).contains("loader id"), "{}: {}", name, text(&o));
        let mut a = vec!["verify", p, "--backend", backend.unwrap_or("stock-recovery")];
        let o = oos_update(&none, &a);
        assert!(o.status.success(), "{}: {}", name, text(&o));
        // the backend stays strict
        a[3] = if backend.is_some() { "stock-recovery" } else { "uboot" };
        let o = oos_update(&none, &a);
        assert!(!o.status.success(), "{}: {}", name, text(&o));
    }

    let card = d.stock_card();
    let state = d.0.join("oos/update/state");
    let before = card_sum(&card);
    let install = |board: &Path| {
        let (p, c, st) = (d.0.join("s.oosupd"), card.to_str().unwrap(), state.to_str().unwrap());
        oos_update(board, &["install", p.to_str().unwrap(), "--card", c, "--state", st, "--execute"])
    };
    // the scope's board file names no kernel kind: arm64
    let o = install(&d.file("stock-board", b"OOS_BOOT_BACKEND=stock-recovery\n"));
    assert!(!o.status.success() && text(&o).contains("for x86_64, this system starts arm64"), "{}", text(&o));
    assert_eq!(card_sum(&card), before, "nothing written");
    let vm = d.file("vm-board", b"OOS_BOOT_BACKEND=stock-recovery\nOOS_KERNEL_ARCH=x86_64\n");
    let o = install(&vm);
    assert!(o.status.success() && text(&o).contains("recovery written and read back"), "{}", text(&o));
}

#[test]
fn install_and_first_install_refuse_the_other_backend() {
    let d = Dir::new("install");
    let none = d.file("no-board", b"");
    let stock_board = d.file("stock-board", b"OOS_BOOT_BACKEND=stock-recovery\n");
    let uboot_board = d.file("uboot-board", b"OOS_BOOT_BACKEND=uboot\n");
    assert!(pack(&d, &none, &d.file("u.img", &bootimg(1, &raw_tree())), "u.oosupd", Some("uboot")).status.success());
    assert!(pack(&d, &none, &d.file("s.img", &bootimg(2, &rsce())), "s.oosupd", None).status.success());
    let (u, s) = (d.0.join("u.oosupd"), d.0.join("s.oosupd"));
    let card = d.stock_card();
    let state = d.0.join("oos/update/state");
    let before = card_sum(&card);
    let install = |board: &Path, p: &Path| {
        let (p, c, st) = (p.to_str().unwrap(), card.to_str().unwrap(), state.to_str().unwrap());
        oos_update(board, &["install", p, "--card", c, "--state", st, "--execute"])
    };

    // a package for U-Boot on the stock card, and a stock package on a card of our own
    let o = install(&stock_board, &u);
    assert!(!o.status.success() && text(&o).contains("started by U-Boot"), "{}", text(&o));
    let o = install(&uboot_board, &s);
    assert!(!o.status.success() && text(&o).contains("started by the stock loader"), "{}", text(&o));
    // the first install from the stock system takes no package for U-Boot
    let save = d.0.join("save");
    let (c, sv) = (card.to_str().unwrap(), save.to_str().unwrap());
    let o =
        oos_update(&none, &["gel-install", u.to_str().unwrap(), "--card", c, "--save", sv, "--any-model", "--execute"]);
    assert!(!o.status.success() && text(&o).contains("not from the stock system"), "{}", text(&o));
    assert!(!save.exists(), "no rescue set either");
    assert_eq!(card_sum(&card), before, "nothing written");
    assert!(!state.exists(), "no update state");

    // the matching one installs
    let o = install(&stock_board, &s);
    assert!(o.status.success() && text(&o).contains("recovery written and read back"), "{}", text(&o));
    let mut f = std::fs::File::open(&card).unwrap();
    f.seek(SeekFrom::Start(RECOVERY_LBA * SECTOR)).unwrap();
    let img = bootimg(2, &rsce());
    let mut b = vec![0u8; img.len()];
    f.read_exact(&mut b).unwrap();
    assert_eq!(sha256(&b), sha256(&img));
}

/// `kexec-check` loads a package's kernel: it checks the image's kind first. A package from before packages named their
/// way of starting carries the stock target with a full card's image (a raw device tree); it is refused before
/// anything is loaded, and on a card of our own by its target.
#[cfg(target_os = "linux")]
#[test]
fn kexec_check_refuses_a_legacy_full_card_package() {
    let d = Dir::new("kexec-check");
    let none = d.file("no-board", b"");
    let uboot_board = d.file("uboot-board", b"OOS_BOOT_BACKEND=uboot\n");
    let seed: [u8; 32] = std::fs::read_to_string(KEY)
        .unwrap()
        .lines()
        .find(|l| !l.starts_with('#') && !l.trim().is_empty())
        .and_then(|l| oos_hal::update::hash::unhex(l.trim()))
        .and_then(|b| b.try_into().ok())
        .unwrap();
    let legacy = pkg::build(&seed, "20261127-120000 kernel 6.18", "6.18", &bootimg(1, &raw_tree())).unwrap();
    assert!(legacy.starts_with(format!("OOS-UPDATE 1\ntarget {}\n", pkg::target(Backend::StockRecovery)).as_bytes()));
    let p = d.file("legacy.oosupd", &legacy);
    let p = p.to_str().unwrap();
    let o = oos_update(&none, &["kexec-check", p]);
    assert!(!o.status.success() && text(&o).contains("stock loader would not start it"), "{}", text(&o));
    assert!(!text(&o).contains("loaded"), "{}", text(&o));
    let o = oos_update(&uboot_board, &["kexec-check", p]);
    let takes = format!("takes '{}'", pkg::target(Backend::Uboot));
    assert!(!o.status.success() && text(&o).contains(&takes), "{}", text(&o));
}
