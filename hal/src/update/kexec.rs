// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Trial start by kexec (docs/update.md, "Trial start by kexec").
//!
//! OOS has no loader of its own, so it cannot count starts before rcS: a new kernel or initramfs that hangs before
//! `oos-oneshot` would start again at every power-on, and only taking the card out would help. So an update first
//! starts the new image's kernel and initramfs from the running OOS, by kexec, with `recovery` left as it is (it
//! still holds the running build, so the boot selection can stay). A capable receiver reads the candidate from the
//! rollback slot, carrying only its signed header in the new initramfs (`staged`, docs/update.md). Otherwise the
//! package rides along in the new initramfs
//! (`/oos-kexec.oosupd`), with the key that verified it (`/oos-kexec.key`: a new build may trust other keys) and the
//! device tree the scope started with (`/oos-kexec.dt`). Only that start, once it reached rcS and found the card and
//! /oos, installs it (`oos-update boot`). A hang there: power-cycle; `recovery` still holds the running build.
//!
//! The device tree and where the segments go: a build with kexec-tools (`TOOL`, 0.1.7 and later) starts every image
//! with `kexec_load` through them (`kexec -c --dtb`, `load_with_tree`), above `segments_from`. An image whose `second`
//! (the RSCE container with the tree) differs from the tree the scope started with (`BOOTED_DT`) gets its own tree
//! with the changes the loader made to the running one (`fdt::with_loader_changes`): the tree a power-on would give
//! it; the same tree is the running one without the old ramdisk. `kexec_file_load` (`load`) is left for a build
//! without the tool: it keeps the running tree, but puts the initramfs right behind the new kernel, low in memory,
//! over the loader's reserved ramdisk area and the GIC's tables when it is large (a 68 MB one on the unit: no root).
//! A build without the tool refuses an image with another tree. What it does not try: the start runs on warm
//! hardware, so a kernel that only fails from a cold start passes.
//!
//! Only an image that knows how to finish such a start can take it: its package says so with the signed line
//! `trial kexec` (`LINE`), which `oos-update pack` writes. Older packages install the direct way.

use super::card::check_image;

pub mod budget;
pub mod evidence;
pub mod staged;
pub mod undo;
pub mod watchdog;

/// The signed package line of an image that finishes its own install after a kexec start.
pub const LINE: (&str, &str) = ("trial", "kexec");
/// Where the package is in the initramfs of the kexec start.
pub const PACKAGE: &str = "/oos-kexec.oosupd";
/// The key that verified the package, one hex line, in the same initramfs.
pub const KEY_FILE: &str = "/oos-kexec.key";
/// The device tree section the scope started with, in the same initramfs.
pub const DT_FILE: &str = "/oos-kexec.dt";
/// The device tree section of the image the loader started (`oos-update boot` saves it; a kexec start carries it on).
pub const BOOTED_DT: &str = "/tmp/oos-booted.dt";
/// kexec-tools in the image: a kexec start with another device tree (`load_with_tree`).
pub const TOOL: &str = "/bin/kexec";
/// The lowest address for the segments of a kexec start with kexec-tools (`--mem-min`), unless the GIC's tables lie
/// higher. The GICv3 keeps the LPI and ITS tables of the running kernel across kexec (it cannot be told new ones), and
/// the started kernel takes them over and writes to them; `/proc/iomem` does not show them, so kexec-tools would put a
/// segment over them (seen: the initramfs at 0xa200000 over the tables at 0xa320000..0xa400000, which the new kernel
/// then found damaged: "rootfs image is not initramfs", no root). They are allocated early, low in memory.
pub const SEGMENTS_FROM: u64 = 1 << 30;

/// The lowest address for the segments, from the running kernel's log: above `SEGMENTS_FROM` and above every GIC table
/// it names (`... LPI ... table @0x...`, `ITS@<frame>: allocated ... @<table>`: the last address of a line), rounded up
/// to a GiB.
pub fn segments_from(log: &str) -> u64 {
    let mut top = 0u64;
    for l in log.lines().filter(|l| l.contains("GIC") || l.contains("ITS")) {
        // the last one: in `ITS@0xfee20000: allocated ... @a380000` the first is the ITS' register frame
        let Some((_, part)) = l.rsplit_once('@') else { continue };
        let hex = part.trim_start_matches("0x");
        let end = hex.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(hex.len());
        if let Ok(a) = u64::from_str_radix(&hex[..end], 16) {
            top = top.max(a);
        }
    }
    // a table at an address is at most a few MiB long
    SEGMENTS_FROM.max((top + (16 << 20)).div_ceil(1 << 30) << 30)
}

/// The arguments of kexec-tools for a load with a tree (`load_with_tree`: an update's kexec start and the SDR104
/// trial), the files in `dir`, the segments from `from` (`segments_from`). `-c`: `kexec_load` (kexec-tools 2.0.32
/// would take kexec_file_load and drop the tree without a word). `-i`: purgatory starts the kernel without hashing
/// the segments first; with the caches off that hash of a payload near the ceiling outlasted the watchdog, as a fork
/// reported (not verified here; docs/update.md, "Purgatory digest"). What is loaded was checked before the load.
/// `-d`: kexec-tools tells what it does (segments, addresses), which `evidence` keeps the tail of.
pub fn tool_args(dir: &std::path::Path, from: u64, cmdline: &str) -> Vec<String> {
    let p = |n: &str| dir.join(n).display().to_string();
    vec![
        "-c".into(),
        "-i".into(),
        "-d".into(),
        format!("--mem-min=0x{:x}", from),
        "-l".into(),
        p("Image"),
        format!("--initrd={}", p("initrd")),
        format!("--dtb={}", p("tree.dtb")),
        format!("--command-line={}", cmdline),
    ]
}

/// The tree the running kernel got from the loader (or from the kexec start before).
pub const RUNNING_TREE: &str = "/sys/firmware/fdt";
/// Kernel command line word of a kexec start: `oos.kexec=install[,downgrade][,force]`.
pub const KEY: &str = "oos.kexec=";

/// Does this package's image finish a kexec start?
pub fn announced(m: &super::pkg::Manifest) -> bool {
    m.extra.iter().any(|(k, v)| k == LINE.0 && v == LINE.1)
}

/// Kernel, ramdisk and second of an image.
pub type Parts<'a> = (&'a [u8], &'a [u8], &'a [u8]);

/// The sections of a checked image: kernel, ramdisk, second.
pub fn parts(img: &[u8]) -> Result<Parts<'_>, String> {
    let info = check_image(img)?;
    let le = |at: usize| u32::from_le_bytes([img[at], img[at + 1], img[at + 2], img[at + 3]]) as usize;
    let (ks, rs, ss) = (le(8), le(16), le(24));
    let page = 2048;
    let k0 = page;
    let r0 = k0 + ks.div_ceil(page) * page;
    let s0 = r0 + rs.div_ceil(page) * page;
    debug_assert!(s0 + ss <= info.len);
    Ok((&img[k0..k0 + ks], &img[r0..r0 + rs], &img[s0..s0 + ss]))
}

/// Where the device tree section of an image is, from its header page alone: (offset, length). For the image the loader
/// just started, which it has checked.
pub fn tree_at(header: &[u8]) -> Option<(usize, usize)> {
    super::card::image_header(header).ok()?;
    let le = |at: usize| u32::from_le_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]) as usize;
    let page = 2048;
    let s0 = page + le(8).div_ceil(page) * page + le(16).div_ceil(page) * page;
    Some((s0, le(24)))
}

/// A newc cpio archive of regular files (`name`, mode, data), with its trailer.
pub fn newc(files: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let put = |out: &mut Vec<u8>, ino: u32, name: &str, mode: u32, data: &[u8]| {
        let name0 = name.len() + 1;
        let fields = [ino, mode, 0, 0, 1, 0, data.len() as u32, 0, 0, 0, 0, name0 as u32, 0];
        out.extend_from_slice(b"070701");
        for f in fields {
            out.extend_from_slice(format!("{:08x}", f).as_bytes());
        }
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    };
    for (i, (name, mode, data)) in files.iter().enumerate() {
        put(&mut out, 1000 + i as u32, name, *mode, data);
    }
    put(&mut out, 0, "TRAILER!!!", 0, b"");
    out
}

/// The initramfs of the kexec start: the image's own ramdisk, then an uncompressed archive with the package, its key and
/// the running device tree. The kernel unpacks archives one after the other; the second must start at a multiple of 4
/// (the ramdisk length already is one).
pub fn initrd(ramdisk: &[u8], package: &[u8], key: &[u8; 32], dt: &[u8]) -> Vec<u8> {
    handoff(ramdisk, PACKAGE, package, key, dt)
}

pub(super) fn handoff(ramdisk: &[u8], file: &'static str, package: &[u8], key: &[u8; 32], dt: &[u8]) -> Vec<u8> {
    let mut b = ramdisk.to_vec();
    b.resize(ramdisk.len().div_ceil(4) * 4, 0);
    let k = format!("{}\n", super::hash::hex(key));
    let n = |p: &'static str| p.trim_start_matches('/');
    b.extend_from_slice(&newc(&[
        (n(file), 0o100600, package),
        (n(KEY_FILE), 0o100600, k.as_bytes()),
        (n(DT_FILE), 0o100600, dt),
    ]));
    b
}

/// What a kexec start is to do with the package.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Flags {
    pub downgrade: bool,
    pub force: bool,
}

/// The command line of the kexec start: the running one (the loader built it from the same device tree) with the word
/// for the install.
pub fn cmdline(running: &str, f: Flags) -> String {
    install_cmdline(running, f, false)
}

pub fn install_cmdline(running: &str, f: Flags, staged: bool) -> String {
    // initramfs_async=0: the package is unpacked before any driver probes, not alongside them
    let mut w: Vec<&str> =
        running.split_whitespace().filter(|w| !w.starts_with(KEY) && !w.starts_with("initramfs_async=")).collect();
    w.push("initramfs_async=0");
    let mut v = String::from(KEY);
    v.push_str("install");
    if staged {
        v.push_str(",staged");
    }
    if f.downgrade {
        v.push_str(",downgrade");
    }
    if f.force {
        v.push_str(",force");
    }
    w.push(&v);
    w.join(" ")
}

/// The install word of the running kernel's command line, if this is a kexec start.
pub fn flags(cmdline: &str) -> Option<Flags> {
    receive(cmdline).map(|(f, _)| f)
}

/// Strictly select one handoff. Unknown, duplicate or malformed words cannot select a different receiver.
pub fn receive(cmdline: &str) -> Option<(Flags, bool)> {
    let mut words = cmdline.split_whitespace().filter_map(|w| w.strip_prefix(KEY));
    let mut parts = words.next()?.split(',');
    if parts.next() != Some("install") || words.next().is_some() {
        return None;
    }
    let mut f = Flags::default();
    let mut staged = false;
    for p in parts {
        let flag = match p {
            "downgrade" => &mut f.downgrade,
            "force" => &mut f.force,
            "staged" => &mut staged,
            _ => return None,
        };
        if std::mem::replace(flag, true) {
            return None;
        }
    }
    Some((f, staged))
}

/// The running kernel's command line.
pub fn running_cmdline() -> String {
    std::fs::read_to_string("/proc/cmdline").unwrap_or_default().trim().to_string()
}

/// The steps of a kexec start, in their order: `sync`, then `last` (the watchdog's last ping, `watchdog::Handoff`),
/// then `reboot`, which returns only on failure. A `last` that fails is returned instead of the jump. Host-testable;
/// `start` runs it with the system calls.
pub fn jump(sync: impl FnOnce(), last: impl FnOnce() -> Result<(), String>, reboot: impl FnOnce() -> String) -> String {
    sync();
    match last() {
        Ok(()) => reboot(),
        Err(e) => e,
    }
}

#[cfg(target_os = "linux")]
mod sys {
    // the generic syscall table (arm64): the musl target of the libc crate does not name it there. x86_64 has its own
    // number (320; 294 is inotify_init1 there), which the libc crate names
    #[cfg(not(target_arch = "x86_64"))]
    const SYS_KEXEC_FILE_LOAD: libc::c_long = 294;
    #[cfg(target_arch = "x86_64")]
    use libc::SYS_kexec_file_load as SYS_KEXEC_FILE_LOAD;
    const KEXEC_FILE_UNLOAD: libc::c_ulong = 1;

    fn memfd(name: &str, data: &[u8]) -> Result<std::fs::File, String> {
        use std::io::Write;
        use std::os::fd::FromRawFd;
        let n = std::ffi::CString::new(name).map_err(|e| format!("memfd name: {}", e))?;
        let fd = unsafe { libc::memfd_create(n.as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
        }
        let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
        f.write_all(data).map_err(|e| format!("memfd: {}", e))?;
        Ok(f)
    }

    /// Load kernel and initramfs for the next `start` (kexec_file_load; the kernel keeps its own device tree).
    pub fn load(kernel: &[u8], initrd: &[u8], cmdline: &str) -> Result<(), String> {
        super::budget::load(kernel.len(), initrd.len(), 0, || load_file(kernel, initrd, cmdline))
    }

    fn load_file(kernel: &[u8], initrd: &[u8], cmdline: &str) -> Result<(), String> {
        use std::os::fd::AsRawFd;
        let k = memfd("oos-kexec-kernel", kernel)?;
        let i = memfd("oos-kexec-initrd", initrd)?;
        let c = std::ffi::CString::new(cmdline).map_err(|_| "command line with a NUL")?;
        let len = c.as_bytes_with_nul().len();
        let r = unsafe {
            libc::syscall(
                SYS_KEXEC_FILE_LOAD,
                k.as_raw_fd(),
                i.as_raw_fd(),
                len as libc::c_ulong,
                c.as_ptr(),
                0 as libc::c_ulong,
            )
        };
        if r != 0 {
            return Err(format!("kexec_file_load: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// The running kernel's log (klogctl), for `segments_from`.
    fn kernel_log() -> String {
        let mut b = vec![0u8; 1 << 20];
        // SYSLOG_ACTION_READ_ALL
        let n = unsafe { libc::klogctl(3, b.as_mut_ptr() as *mut libc::c_char, b.len() as libc::c_int) };
        b.truncate(n.max(0) as usize);
        String::from_utf8_lossy(&b).into_owned()
    }

    /// Load kernel, initramfs and device tree for the next `start`, through kexec-tools (`kexec_load`, which takes a
    /// tree), with the arguments of `tool_args`.
    pub fn load_with_tree(kernel: &[u8], initrd: &[u8], tree: &[u8], cmdline: &str) -> Result<(), String> {
        load_with_tree_kept(kernel, initrd, tree, cmdline, |_, _| {})
    }

    /// `load_with_tree`, with `kept` called once the tool has run, whatever it said: the arguments it got
    /// (`evidence::tool_flags` picks the flags from them) and its output, for the evidence of the start.
    pub fn load_with_tree_kept(
        kernel: &[u8],
        initrd: &[u8],
        tree: &[u8],
        cmdline: &str,
        kept: impl FnOnce(&[String], &std::process::Output),
    ) -> Result<(), String> {
        super::budget::load(kernel.len(), initrd.len(), tree.len(), || load_tree(kernel, initrd, tree, cmdline, kept))
    }

    fn load_tree(
        kernel: &[u8],
        initrd: &[u8],
        tree: &[u8],
        cmdline: &str,
        kept: impl FnOnce(&[String], &std::process::Output),
    ) -> Result<(), String> {
        let dir = std::path::Path::new("/tmp/oos-kexec");
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
        let r = (|| {
            for (n, d) in [("Image", kernel), ("initrd", initrd), ("tree.dtb", tree)] {
                std::fs::write(dir.join(n), d).map_err(|e| format!("{}: {}", n, e))?;
            }
            let from = super::segments_from(&kernel_log());
            let args = super::tool_args(dir, from, cmdline);
            let o = std::process::Command::new(super::TOOL)
                .args(&args)
                .output()
                .map_err(|e| format!("{}: {}", super::TOOL, e))?;
            kept(&args, &o);
            if !o.status.success() {
                let err = String::from_utf8_lossy(&o.stderr);
                return Err(format!("kexec -l: {}", err.lines().last().unwrap_or("failed")));
            }
            Ok(())
        })();
        // the kernel has its own copy now
        let _ = std::fs::remove_dir_all(dir);
        r
    }

    /// Forget a loaded kernel (either way it was loaded: both fill the same slot).
    pub fn unload() -> Result<(), String> {
        let r = unsafe {
            libc::syscall(SYS_KEXEC_FILE_LOAD, -1, -1, 0 as libc::c_ulong, std::ptr::null::<u8>(), KEXEC_FILE_UNLOAD)
        };
        if r != 0 {
            return Err(format!("kexec unload: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    pub fn loaded() -> bool {
        std::fs::read_to_string("/sys/kernel/kexec_loaded").is_ok_and(|s| s.trim() == "1")
    }

    /// Start the loaded kernel. Returns only on failure. The caller has synced and unmounted (the kernel does not);
    /// `last` runs after the final sync, right before the jump (`super::jump`).
    pub fn start(last: impl FnOnce() -> Result<(), String>) -> String {
        super::jump(
            || unsafe { libc::sync() },
            last,
            || {
                let r = unsafe { libc::reboot(libc::LINUX_REBOOT_CMD_KEXEC) };
                format!("reboot(KEXEC) returned {}: {}", r, std::io::Error::last_os_error())
            },
        )
    }
}

#[cfg(target_os = "linux")]
pub use sys::{load, load_with_tree, load_with_tree_kept, loaded, start, unload};

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a newc archive back: (name, mode, data).
    fn read_newc(mut b: &[u8]) -> Vec<(String, u32, Vec<u8>)> {
        let mut out = Vec::new();
        loop {
            assert_eq!(&b[..6], b"070701");
            let f =
                |i: usize| u32::from_str_radix(std::str::from_utf8(&b[6 + i * 8..14 + i * 8]).unwrap(), 16).unwrap();
            let (mode, size, nlen) = (f(1), f(6) as usize, f(11) as usize);
            let name = String::from_utf8(b[110..110 + nlen - 1].to_vec()).unwrap();
            // every header starts at a multiple of 4, so aligning within `b` is aligning in the archive
            let at = (110 + nlen).div_ceil(4) * 4;
            let data = b[at..at + size].to_vec();
            b = &b[(at + size).div_ceil(4) * 4..];
            if name == "TRAILER!!!" {
                assert!(b.is_empty());
                return out;
            }
            out.push((name, mode, data));
        }
    }

    #[test]
    fn archive_reads_back() {
        let a = newc(&[("oos-kexec.oosupd", 0o100600, b"package bytes"), ("x", 0o100644, b"")]);
        assert_eq!(a.len() % 4, 0);
        let r = read_newc(&a);
        assert_eq!(
            r,
            vec![("oos-kexec.oosupd".into(), 0o100600, b"package bytes".to_vec()), ("x".into(), 0o100644, vec![])]
        );
    }

    #[test]
    fn initrd_appends_at_a_multiple_of_four() {
        let rd = vec![0x1f, 0x8b, 8, 0, 1, 2, 3, 4];
        let i = initrd(&rd, b"pkg", &[0xab; 32], b"tree");
        assert_eq!(&i[..8], &rd[..]);
        assert_eq!(&i[8..14], b"070701");
        let a = read_newc(&i[8..]);
        assert_eq!(a[0].2, b"pkg");
        assert_eq!(a[1].2, format!("{}\n", "ab".repeat(32)).as_bytes());
        assert_eq!((a[2].0.as_str(), a[2].2.as_slice()), ("oos-kexec.dt", &b"tree"[..]));
    }

    #[test]
    fn tree_from_the_header() {
        let mut h = vec![0u8; 2048];
        h[..8].copy_from_slice(b"ANDROID!");
        for (at, v) in [(8, 5000u32), (16, 2049), (24, 300), (36, 2048)] {
            h[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        assert_eq!(tree_at(&h), Some((2048 + 3 * 2048 + 2 * 2048, 300)));
        assert_eq!(tree_at(&[0u8; 2048]), None);
    }

    #[test]
    fn segments_stay_above_the_gic_tables() {
        // the unit's log (RK3399, 4 GiB): every table below 1 GiB
        let log = "[    8.516497] ITS [mem 0xfee20000-0xfee3ffff]
[    8.521765] ITS@0x00000000fee20000: allocated 65536 Devices @a380000 (flat, esz 8, psz 64K, shr 0)
[    8.537289] GICv3: using LPI property table @0x000000000a320000
[    8.550501] GICv3: CPU0: using allocated LPI pending table @0x000000000a330000
[    8.948864] GICv3: CPU5: using allocated LPI pending table @0x0000000002400000
[    9.000000] other: x @0x0000000f00000000";
        assert_eq!(segments_from(log), 1 << 30, "the ITS' register frame near 4 GiB is no table");
        assert_eq!(segments_from(""), 1 << 30, "no log: 1 GiB");
        assert_eq!(segments_from("GICv3: CPU0: using allocated LPI pending table @0x0000000050000000"), 2 << 30);
    }

    // Break it catches: a last ping of the watchdog before the final sync (a sync can take seconds: the ping's age at
    // the jump would grow by it), or a jump after a failed ping (docs/update.md, "Kexec payload and watchdog margin")
    #[test]
    fn the_last_step_runs_after_the_sync_and_right_before_the_jump() {
        let log = std::cell::RefCell::new(Vec::new());
        let step = |s: &'static str| log.borrow_mut().push(s);
        let reboot = || {
            step("reboot");
            String::from("returned")
        };
        let ping = || {
            step("ping");
            Ok(())
        };
        let e = jump(|| step("sync"), ping, reboot);
        assert_eq!((e.as_str(), &log.borrow()[..]), ("returned", &["sync", "ping", "reboot"][..]));
        log.borrow_mut().clear();
        let e = jump(|| step("sync"), || Err("ping failed".into()), reboot);
        assert_eq!((e.as_str(), &log.borrow()[..]), ("ping failed", &["sync"][..]));
    }

    // Break it catches: a load through kexec-tools without `-i`, whose purgatory hashes the whole payload with the
    // caches off before the new kernel starts (a watchdog reset at a payload near the ceiling, docs/update.md), without
    // `-d`, whose output the evidence keeps, or without `-c`, which drops the tree
    #[test]
    fn kexec_tools_loads_with_the_tree_and_without_the_purgatory_digest() {
        let a = tool_args(std::path::Path::new("/tmp/oos-kexec"), 1 << 30, "console=ttyFIQ0 oos.kexec=install");
        assert_eq!(
            a,
            [
                "-c",
                "-i",
                "-d",
                "--mem-min=0x40000000",
                "-l",
                "/tmp/oos-kexec/Image",
                "--initrd=/tmp/oos-kexec/initrd",
                "--dtb=/tmp/oos-kexec/tree.dtb",
                "--command-line=console=ttyFIQ0 oos.kexec=install",
            ]
        );
    }

    #[test]
    fn command_line_round_trip() {
        let run = "storagemedia=sd console=ttyFIQ0 oos.kexec=install,force initramfs_async=1 root=/dev/ram";
        let c = cmdline(run, Flags { downgrade: true, force: false });
        assert_eq!(c, "storagemedia=sd console=ttyFIQ0 root=/dev/ram initramfs_async=0 oos.kexec=install,downgrade");
        assert_eq!(flags(&c), Some(Flags { downgrade: true, force: false }));
        assert_eq!(flags("console=ttyFIQ0"), None);
        assert_eq!(flags("oos.kexec=other"), None);
    }
}
