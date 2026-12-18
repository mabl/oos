// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! oos-update: signed OOS updates with rollback (oos_hal::update, docs/update.md).
//!
//!   oos-update staged-keys                 built-in receiver keys, for image build metadata
//!
//! On the unit:
//!   oos-update status [--quick]            what recovery and the rollback slot hold, trial state, boot mode
//!                                          (--quick: headers only, no SHA-256 over the images)
//!   oos-update install FILE.oosupd [--execute] [--downgrade] [--force] [--no-kexec | --new-dt] [--any-build]
//!                                          check the signature, the release statement (ADR 0106; with
//!                                          update.releases_only = on only releases, unless --any-build) and the image
//!                                          (dry run without --execute), then start
//!                                          the new image by kexec with recovery untouched; a capable image is staged
//!                                          in the rollback slot first. That start
//!                                          installs it (rollback slot, recovery, read back, OOS armed), then restarts
//!                                          warm into its first trial start (update.warm_restart = off: it waits for a
//!                                          power cycle).
//!                                          --no-kexec (also: no 'trial kexec') and --new-dt (another device tree,
//!                                          which kexec cannot try) write it directly;
//!                                          it starts on trial at the next power-on
//!   oos-update kexec-check FILE.oosupd     load the package's kernel and initramfs for a kexec start and unload them
//!                                          again: nothing written, no restart
//!   oos-update rollback [--execute]        write the rollback image back to recovery and arm OOS
//!   oos-update gel-install FILE.oosupd --save DIR [--any-model] [--reinstall] [--execute]
//!                                          first install from the running stock system, rescue set in DIR; again on
//!                                          a card with a valid OOS image it only selects OOS (--reinstall: writes it)
//!                                          --any-model: also on a model whose hardware variant OOS has not run on
//!                                          yet (hal target `variants`; docs/install-usb.md 4)
//!   oos-update confirm                     end the trial by hand (the watcher normally does it); only once the image
//!                                          on trial runs
//!   oos-update leave                       before another system takes over: the state forgets the installed build
//!                                          and the rollback image (no downgrade check, no rollback); nothing on the
//!                                          card changes; refused while an update is open
//!   oos-update disarm                      early boot: restore stock selection, without update state
//!   oos-update maskrom [--execute]         restart into the boot ROM's USB download, where a host starts an image
//!                                          over USB (dry run without --execute); only when the running kernel has
//!                                          the reboot mode 'maskrom' (--modes DIR: where it lists its modes) and no
//!                                          start-up watcher judges this start
//!   oos-update arm                         select OOS for the next power-on: only a valid image in recovery, never
//!                                          while an update job runs (oos-boot-oos-again)
//!   oos-update mode oneshot|persist        oneshot (default): every power-on after an OOS start boots stock;
//!                                          persist: OOS arms itself again after every confirmed start
//!   oos-update boot                        rcS, early: check the state against recovery (an image written outside
//!                                          an update is untracked); count the start of a trial image; a trial image
//!                                          that starts a second time without confirmation is rolled back at once
//!                                          exit 10 after a kexec install: rcS may restart warm when opted in
//!   oos-update card --setting VALUE        rcS, early: the boot card's SDR104 trial (VALUE: boot.card_bus of
//!                                          system.conf; sdr104 asks for it); a trial restarts by kexec into the
//!                                          running image with SDR104 in its device tree (docs/boot.md)
//!   oos-update watch [--status FILE]       rcS, background: judge the start (oos-ui stable 20 s and start-up
//!                                          finished = good; 3 oos-ui crashes or no end in 180 s = bad), then confirm
//!                                          (+ arm in persist mode) or roll back; message in /tmp/oos-update.notice;
//!                                          a card trial start also by its card timing (SDR104 = good)
//! Anywhere:
//!   oos-update verify FILE.oosupd [--keys FILE] [--backend stock-recovery|uboot]
//!                                          signature, release statement and image check, no card access; says how
//!                                          the image is started (--backend: refuses a package for the other way)
//!   oos-update keygen [--out FILE]         new signing key (default ~/.config/oos/update-signing.key, mode 0600),
//!                                          prints the public key line for oos/keys/update.pub
//!   oos-update pack --image IMG --build ID [--kernel REL] [--key FILE] [--backend stock-recovery|uboot] --out FILE
//!                   [--release vX.Y.Z --attestation SHA256 --release-key FILE]   the release statement (ADR 0106)
//!                                          --backend: how the image is started, which its target names (default
//!                                          stock-recovery); a card of our own with U-Boot takes only uboot packages
//!
//! Common options: --card /dev/mmcblk0, --state /oos/update/state, --keys FILE (extra trusted keys: verify, and
//! install on a card file for tests; refused for the unit's card).

#[path = "oos_update/output.rs"]
mod output;

// Progress is observational: losing a reader must never interrupt storage or cleanup.
macro_rules! out {
    ($($arg:tt)*) => { output::stdout(format_args!($($arg)*)) };
}
macro_rules! err {
    ($($arg:tt)*) => { output::stderr(format_args!($($arg)*)) };
}

use oos_hal::cardmode;
use oos_hal::update::{self, card, hash::hex, kexec, pkg, restart, Card, InstallOpt, State};
use std::path::{Path, PathBuf};

const NOTICE: &str = "/tmp/oos-update.notice";

struct Args {
    rest: Vec<String>,
    flags: Vec<String>,
    vals: Vec<(String, String)>,
}

impl Args {
    fn parse() -> Args {
        let mut a = Args { rest: Vec::new(), flags: Vec::new(), vals: Vec::new() };
        let mut it = std::env::args().skip(1);
        while let Some(s) = it.next() {
            match s.as_str() {
                "--execute" | "--downgrade" | "--force" | "--quick" | "--any-model" | "--reinstall" | "--no-kexec"
                | "--new-dt" | "--any-build" => a.flags.push(s),
                _ if s.starts_with("--") => {
                    let v = it.next().unwrap_or_else(|| die(&format!("{} needs a value", s)));
                    a.vals.push((s, v));
                }
                _ => a.rest.push(s),
            }
        }
        a
    }
    fn flag(&self, f: &str) -> bool {
        self.flags.iter().any(|x| x == f)
    }
    fn val(&self, k: &str) -> Option<&str> {
        self.vals.iter().rev().find(|(x, _)| x == k).map(|(_, v)| v.as_str())
    }
}

fn die(msg: &str) -> ! {
    err!("oos-update: {}", msg);
    std::process::exit(1)
}

/// Lines also to the kernel log (and the panel console, which shows when oos-ui is down).
fn tell(msg: &str) {
    out!("{}", msg);
    // one write per line: every write to /dev/kmsg is a record of its own
    let line = format!("oos-update: {}\n", msg);
    for dev in ["/dev/kmsg", "/dev/tty1"] {
        if Path::new(dev).exists() {
            let _ = std::fs::OpenOptions::new().append(true).open(dev).and_then(|mut f| {
                use std::io::Write;
                f.write_all(line.as_bytes())
            });
        }
    }
}

fn notice(msg: &str) {
    let _ = std::fs::write(NOTICE, format!("{}\n", msg));
    tell(msg);
}

fn open_card(a: &Args, write: bool) -> Card {
    try_open_card(a, write).unwrap_or_else(|e| die(&e))
}

/// Open without exiting, so callers such as interrupted-install reconciliation can keep booting.
fn try_open_card(a: &Args, write: bool) -> Result<Card, String> {
    let path = a.val("--card").unwrap_or("/dev/mmcblk0");
    Card::open(Path::new(path), write).map_err(|e| format!("{}: {}", path, e))
}

/// The SD card as the stock system names it.
fn stock_card() -> Option<String> {
    ["mmcblk0", "mmcblk1"].iter().find_map(|n| {
        let dev = std::fs::canonicalize(format!("/sys/block/{}/device", n)).ok()?;
        dev.to_string_lossy().contains(&card::card_controller()).then(|| format!("/dev/block/{}", n))
    })
}

/// First install from the stock system (docs/install-usb.md); `shell/do_extract.sh` of the update file runs this.
fn gel_install(a: &Args) {
    let f = a
        .rest
        .get(1)
        .unwrap_or_else(|| die("gel-install FILE.oosupd --save DIR [--any-model] [--reinstall] [--execute]"));
    let save = a.val("--save").unwrap_or_else(|| die("gel-install needs --save DIR on the USB stick"));
    let p = read_file(f);
    let opt = update::first::FirstOpt {
        execute: a.flag("--execute"),
        any_model: a.flag("--any-model"),
        reinstall: a.flag("--reinstall"),
    };
    let path = a
        .val("--card")
        .map(str::to_string)
        .or_else(stock_card)
        .unwrap_or_else(|| die(&format!("no SD card on {}", card::card_controller())));
    out!("card {}", path);
    let vendor = std::fs::read(a.val("--vendor").unwrap_or("/rigol/data/vendor.bin")).ok();
    let mut c = Card::open(Path::new(&path), opt.execute).unwrap_or_else(|e| die(&format!("{}: {}", path, e)));
    let keys = keys(a, c.is_file().unwrap_or_else(|e| die(&e.to_string())));
    let r = update::first::first_install(&mut c, &p, &keys, Path::new(save), vendor.as_deref(), &opt, &mut |l| {
        out!("{}", l)
    });
    if let Err(e) = r {
        die(&e);
    }
}

fn state_path(a: &Args) -> PathBuf {
    PathBuf::from(a.val("--state").unwrap_or(update::STATE_PATH))
}

/// The built-in keys; `--keys FILE` adds keys for `verify` only (and for tests on a card file, never on the unit's card).
fn keys(a: &Args, extra: bool) -> Vec<[u8; 32]> {
    let mut k = update::trusted_keys();
    if !extra && a.val("--keys").is_some() {
        die("--keys is for verify (and card-file tests) only");
    }
    if let Some(f) = a.val("--keys") {
        let t = std::fs::read_to_string(f).unwrap_or_else(|e| die(&format!("{}: {}", f, e)));
        k.extend(pkg::parse_keys(&t));
    }
    k
}

/// The state file lives on /oos: refuse to work without it (a fresh state would forget the rollback image).
fn need_data(a: &Args) {
    if !data_mounted(a) {
        die("/oos (OOS data partition) is not mounted: the update state lives there (oos-mount-data)");
    }
}

/// /oos is mounted, or the state is elsewhere (`--state`); also when /proc/mounts cannot be read.
fn data_mounted(a: &Args) -> bool {
    a.val("--state").is_some()
        || std::fs::read_to_string("/proc/mounts")
            .map_or(true, |m| m.lines().any(|l| l.split_whitespace().nth(1) == Some("/oos")))
}

/// The release statement of a checked header, and the package's SHA-256 to compare with a release's SHA256SUMS. Exits
/// on a false statement, and with `only` (an install while the scope takes only releases) on anything but a checked
/// release.
fn provenance(p: &[u8], m: &pkg::Manifest, only: bool) {
    let pv = update::release::admit(m, &update::release_keys(), only).unwrap_or_else(|e| die(&e));
    out!("{}", pv.line());
    out!("package sha256 {}", hex(&update::hash::sha256(p)));
}

/// `--backend stock-recovery|uboot`, the stock loader without it.
fn backend_arg(a: &Args) -> card::Backend {
    match a.val("--backend") {
        None => card::Backend::StockRecovery,
        Some(n) => {
            card::Backend::from_name(n).unwrap_or_else(|| die(&format!("--backend {}: stock-recovery or uboot", n)))
        }
    }
}

/// What a card of our own does instead of a boot selection.
const NO_STOCK: &str = "a card of our own holds no stock system: U-Boot starts OOS at every power-on";

fn read_file(p: &str) -> Vec<u8> {
    std::fs::read(p).unwrap_or_else(|e| die(&format!("{}: {}", p, e)))
}

fn main() {
    let a = Args::parse();
    let cmd = a.rest.first().map(String::as_str).unwrap_or("status");
    match cmd {
        "status" => status(&a),
        "verify" => {
            let f = a.rest.get(1).unwrap_or_else(|| die("verify FILE"));
            let p = read_file(f);
            let keys = keys(&a, true);
            // without --backend: the way of starting the package names, of this family
            let backend = match a.val("--backend") {
                Some(_) => backend_arg(&a),
                None => pkg::verify_header(&p, &keys)
                    .ok()
                    .and_then(|h| pkg::backend_of(&h.manifest.target))
                    .unwrap_or(card::Backend::StockRecovery),
            };
            match pkg::verify(&p, &keys, backend) {
                Ok((h, img)) => {
                    let m = &h.manifest;
                    out!("{}: signature ok (key {}), build {}, {} bytes", f, hex(&m.key), m.build, m.size);
                    // what the package is, not whether this scope would install it (`install` says that)
                    provenance(&p, m, false);
                    // either kind of kernel: a host has no running image to compare it with (`install` checks that)
                    match card::check_image_startable(img, backend) {
                        Ok(i) => out!("image '{}', loader id {} ok", i.name, hex(&i.id)),
                        Err(e) => die(&format!("image: {}", e)),
                    }
                    out!("target {}: for an image started by {}", m.target, backend.describe());
                }
                Err(e) => die(&e),
            }
        }
        "install" => install(&a),
        "gel-install" => gel_install(&a),
        "kexec-check" => kexec_check(&a),
        "rollback" => {
            need_data(&a);
            let ex = a.flag("--execute");
            let mut c = open_card(&a, ex);
            match update::rollback(&mut c, &state_path(&a), "by hand", ex, None) {
                Ok(r) => r.lines.iter().for_each(|l| out!("{}", l)),
                Err(e) => die(&e),
            }
        }
        "confirm" => {
            need_data(&a);
            let running = std::fs::read_to_string("/etc/oos-build").ok();
            match update::confirm_running(&state_path(&a), None, running.as_deref()) {
                Ok(true) => out!("trial ended: the image in recovery is confirmed"),
                Ok(false) => out!("no image on trial"),
                Err(e) => die(&e),
            }
        }
        "leave" => {
            need_data(&a);
            let persist = update::reconcile::leave(&state_path(&a)).unwrap_or_else(|e| die(&e));
            out!("update tracking cleared: recovery and the rollback slot are untracked; nothing on the card changed");
            out!(
                "mode {}; the next power-on follows the boot selection as it is (oos-update status)",
                if persist { "persist" } else { "oneshot" }
            );
        }
        "disarm" => {
            let mut c = open_card(&a, true);
            if !c.backend.has_stock() {
                println!("nothing to disarm: {}", NO_STOCK);
                return;
            }
            c.disarm_oos().unwrap_or_else(|e| die(&e));
            println!("next boot: stock");
        }
        "arm" => {
            need_data(&a);
            let mut c = open_card(&a, true);
            match update::arm_by_hand(&mut c, &state_path(&a)) {
                Ok(_) if !c.backend.has_stock() => out!("{}; recovery holds an image it starts", NO_STOCK),
                Ok(true) => out!("next boot: OOS"),
                Ok(false) => out!("OOS was already selected"),
                Err(e) => die(&e),
            }
        }
        "mode" => {
            need_data(&a);
            let p = state_path(&a);
            // the mode chooses between OOS and stock for the power-on after a start: no choice without stock
            if !card::Backend::of_board_file().has_stock() {
                match a.rest.get(1).map(String::as_str) {
                    None => out!("mode none: {}", NO_STOCK),
                    Some(m) => die(&format!("mode {}: no boot mode on this card: {}", m, NO_STOCK)),
                }
                return;
            }
            match a.rest.get(1).map(String::as_str) {
                // the choice counts from the next power-on: the boot selection follows at once
                Some("persist") => {
                    update::set_mode(&p, true).unwrap_or_else(|e| die(&e));
                    if let Err(e) = update::arm_checked(&mut open_card(&a, true), &p) {
                        out!("not selected for the next power-on yet: {}", e);
                    }
                }
                Some("oneshot") => {
                    update::set_mode(&p, false).unwrap_or_else(|e| die(&e));
                    open_card(&a, true).disarm_oos().unwrap_or_else(|e| die(&e));
                }
                None => {}
                Some(m) => die(&format!("mode '{}': oneshot or persist", m)),
            }
            let st = State::load(&p).unwrap_or_else(|e| die(&e.to_string()));
            out!(
                "mode {}",
                if st.persist {
                    "persist: OOS arms itself again after every confirmed start (an unconfirmed start -> stock next time)"
                } else {
                    "oneshot: the power-on after an OOS start boots stock (oos-boot-oos-again to stay)"
                }
            );
        }
        "maskrom" => maskrom(&a),
        "boot" => boot(&a, notice, keep_booted_tree),
        "watch" => watch(&a),
        "card" => card(&a),
        "keygen" => keygen(&a),
        "pack" => pack(&a),
        "staged-keys" => update::trusted_keys().iter().for_each(|k| out!("{}", hex(k))),
        _ => die(&format!("unknown command '{}' (see the head of fpgad/src/bin/oos-update.rs)", cmd)),
    }
}

/// A read-only capability probe. Old board scripts reject unknown commands without touching hardware.
fn board_can_quiesce(board: &Path) -> bool {
    std::process::Command::new(board).arg("has-kexec-quiesce").output().is_ok_and(|o| o.status.success())
}

fn install(a: &Args) {
    let f = a.rest.get(1).unwrap_or_else(|| die("install FILE.oosupd [--execute] [--no-kexec | --new-dt]"));
    need_data(a);
    let p = read_file(f);
    let opt = InstallOpt { execute: a.flag("--execute"), downgrade: a.flag("--downgrade"), force: a.flag("--force") };
    let mut c = open_card(a, opt.execute);
    let test_card = c.is_file().unwrap_or_else(|e| die(&e.to_string()));
    if opt.execute && !test_card && cardmode::trial_start(&kexec::running_cmdline()) {
        die("this start is the boot card's SDR104 trial: power-cycle into a start at high speed before an update");
    }
    let keys = keys(a, test_card);
    let sp = state_path(a);
    let header = pkg::verify_header(&p, &keys);
    // a header that does not check is refused below, with its reason
    if let Ok(h) = &header {
        // a settings file that cannot be read may hold the switch: refused, unless the shell says --any-build
        let only = !a.flag("--any-build") && update::releases_only().unwrap_or_else(|e| die(&e));
        provenance(&p, &h.manifest, only);
    }
    let announced = header.is_ok_and(|h| kexec::announced(&h.manifest));
    // a card file on the build machine cannot be started
    let requested = !test_card && !a.flag("--no-kexec") && !a.flag("--new-dt") && announced;
    let by_kexec = requested && board_can_quiesce(Path::new("/bin/oos-board"));
    if requested && !by_kexec {
        out!("the running image has no safe kexec teardown: installing directly; power-cycle after installation");
    }
    if !by_kexec {
        if !test_card && !a.flag("--no-kexec") && !a.flag("--new-dt") && !announced {
            out!("the package has no 'trial kexec' line (an older build): written directly, without the kexec trial start");
        }
        if a.flag("--new-dt") {
            out!("--new-dt: written directly; a kernel or device tree that hangs before rcS starts again at every power-on");
        }
        match update::install(&mut c, &sp, &p, &keys, &opt) {
            Ok(r) => r.lines.iter().for_each(|l| out!("{}", l)),
            Err(e) => die(&e),
        }
        return;
    }
    let booted = std::fs::read(kexec::BOOTED_DT).ok();
    let running = update::running_build();
    // with kexec-tools every kexec start goes through it, from the tree the running kernel got; a tree that cannot be
    // read stops here rather than fall back to kexec_file_load, which puts a large initramfs where the loader and the
    // GIC keep theirs
    let running_tree = Path::new(kexec::TOOL).exists().then(|| {
        std::fs::read(kexec::RUNNING_TREE).unwrap_or_else(|e| die(&format!("{}: {}", kexec::RUNNING_TREE, e)))
    });
    match update::kexec_stage(&mut c, &sp, &p, &keys, &opt, booted.as_deref(), running.as_deref(), running_tree.as_deref()) {
        Err(e) if e.contains("device tree") => die(&format!(
            "{}. Try the image on a card you can take out; then --new-dt writes it directly, without the kexec trial start",
            e
        )),
        Err(e) => die(&e),
        Ok((r, None)) => r.lines.iter().for_each(|l| out!("{}", l)),
        Ok((r, Some(s))) => {
            r.lines.iter().for_each(|l| out!("{}", l));
            drop(p);
            start_kexec(&sp, s, kexec::Flags { downgrade: opt.downgrade, force: opt.force });
        }
    }
}

/// The oos-ui loop of rcS, started again after a kexec start that failed. Its process name is not "oos-ui", which
/// `ui_pid` follows.
#[cfg(target_os = "linux")]
const UI_LOOP: &str = "/bin/oos-ui-loop";

/// What was stopped for the kexec start, to put back after a failure.
#[cfg(any(target_os = "linux", test))]
struct Quiet {
    links: Vec<String>,
    routes: Vec<String>,
    display: bool,
    /// how oos-ui ran before `stop_ui`
    ui: UiBefore,
}

#[cfg(target_os = "linux")]
const DRM: &str = "/sys/bus/platform/drivers/rockchip-drm";

/// Devices that write to memory on their own stop before the kexec start; the kernel does not stop them all. The
/// Ethernet controller has no shutdown hook: its receive DMA would go on writing packets into buffers of this kernel,
/// which is memory of the next one by then (seen: the package arrived damaged). The display keeps its IOMMU on, which
/// the next kernel then cannot take over (seen: a dark screen).
#[cfg(target_os = "linux")]
fn quiesce(ui: UiBefore) -> Quiet {
    let out = |args: &[&str]| {
        std::process::Command::new(args[0])
            .args(&args[1..])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let routes: Vec<String> =
        out(&["ip", "-4", "route", "show"]).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    let mut links = Vec::new();
    if let Ok(d) = std::fs::read_dir("/sys/class/net") {
        for e in d.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let up = std::fs::read_to_string(format!("/sys/class/net/{}/flags", n))
                .ok()
                .and_then(|f| u32::from_str_radix(f.trim().trim_start_matches("0x"), 16).ok())
                .is_some_and(|f| f & 1 != 0);
            if n != "lo"
                && up
                && std::process::Command::new("ip")
                    .args(["link", "set", "dev", &n, "down"])
                    .status()
                    .is_ok_and(|x| x.success())
            {
                links.push(n);
            }
        }
    }
    // the display subsystem lets go of the VOPs and their IOMMUs while it still owns them
    let display = Path::new(&format!("{}/display-subsystem", DRM)).exists()
        && std::fs::write(format!("{}/unbind", DRM), "display-subsystem").is_ok();
    tell(&format!(
        "stopped for the kexec start: links {:?}, display {}",
        links,
        if display { "unbound" } else { "left" }
    ));
    Quiet { links, routes, display, ui }
}

/// The board's part of stopping for a kexec start (`oos-board kexec-quiesce`: on the DHO the FPGA's drivers and the PCIe
/// host driver unloaded, PERST low). Ok(true) when the board took its hardware down, Ok(false) without a board script,
/// Err with what the board said when it could not.
#[cfg(target_os = "linux")]
fn board_quiesce() -> Result<bool, String> {
    const BOARD: &str = "/bin/oos-board";
    if !Path::new(BOARD).exists() {
        return Ok(false);
    }
    let o = std::process::Command::new(BOARD).arg("kexec-quiesce").output().map_err(|e| format!("{}: {}", BOARD, e))?;
    let said = String::from_utf8_lossy(&o.stderr).trim().to_string();
    if !o.status.success() {
        return Err(if said.is_empty() { format!("{} kexec-quiesce: {}", BOARD, o.status) } else { said });
    }
    if !said.is_empty() {
        tell(&said);
    }
    Ok(true)
}

/// What the way back from a kexec start that did not jump does on the system: the unit's files and commands
/// (`System`), a fake in `undo_tests.rs`.
#[cfg(any(target_os = "linux", test))]
trait Undo {
    /// The loaded kernel forgotten.
    fn unload(&self) -> Result<(), String>;
    /// /oos writable again after it was closed for the jump (`reopen_data`).
    fn reopen(&self) -> Result<(), String>;
    /// The handoff cleared from the state, `event` its last event.
    fn clear(&self, event: &str) -> Result<(), String>;
    /// The display subsystem bound again.
    fn bind_display(&self) -> Result<(), String>;
    /// One `ip` command.
    fn ip(&self, args: &[&str]) -> Result<(), String>;
    /// `/tmp/oos-ui.off` removed (one that is gone already is no failure).
    fn ui_marker(&self) -> Result<(), String>;
    /// `UI_LOOP` started again, in a session of its own.
    fn ui_loop(&self) -> Result<(), String>;
}

/// The way back, in this order: the loaded kernel forgotten, /oos writable again (`reopen`), the handoff cleared
/// from the state with `event`, then what `stop` stopped (`stopped`): the display, every link, every route (a link
/// that went down took its routes along), oos-ui's marker and its loop as they were before (`UiBefore::restore`: a
/// marker set by hand stays, the loop starts again only when it ran). Every step runs, also after one that failed;
/// each failure goes to `report` with its step's name, and Err names them all (`kexec::undo`).
#[cfg(any(target_os = "linux", test))]
fn back(
    u: &impl Undo,
    event: &str,
    reopen: bool,
    stopped: Option<&Quiet>,
    report: impl FnMut(&str),
) -> Result<(), String> {
    use kexec::undo::step;
    let mut steps = vec![step("unload the kernel", || u.unload())];
    if reopen {
        steps.push(step("reopen /oos", || u.reopen()));
    }
    steps.push(step("clear the handoff", || u.clear(event)));
    if let Some(q) = stopped {
        if q.display {
            steps.push(step("bind the display", || u.bind_display()));
        }
        for n in &q.links {
            steps.push(step(format!("link {} up", n), move || u.ip(&["link", "set", "dev", n, "up"])));
        }
        for r in &q.routes {
            steps.push(step(format!("route {}", r), move || {
                let mut a = vec!["route", "replace"];
                a.extend(r.split_whitespace());
                u.ip(&a)
            }));
        }
        let (unmark, again) = q.ui.restore();
        if unmark {
            steps.push(step("remove /tmp/oos-ui.off", || u.ui_marker()));
        }
        if again {
            steps.push(step("start oos-ui-loop", || u.ui_loop()));
        }
    }
    kexec::undo::run(steps, report)
}

/// The unit's side of `back`, under the update lock `lock`.
#[cfg(target_os = "linux")]
struct System<'a> {
    lock: &'a update::Lock,
    state: &'a Path,
}

#[cfg(target_os = "linux")]
impl Undo for System<'_> {
    fn unload(&self) -> Result<(), String> {
        kexec::unload()
    }
    fn reopen(&self) -> Result<(), String> {
        reopen_data(&DataCard)
    }
    fn clear(&self, event: &str) -> Result<(), String> {
        update::kexec_refused(self.lock, self.state, event)
    }
    fn bind_display(&self) -> Result<(), String> {
        std::fs::write(format!("{}/bind", DRM), "display-subsystem").map_err(|e| format!("{}/bind: {}", DRM, e))
    }
    fn ip(&self, args: &[&str]) -> Result<(), String> {
        ran("ip", std::process::Command::new("ip").args(args).status())
    }
    fn ui_marker(&self) -> Result<(), String> {
        remove_ui_marker()
    }
    fn ui_loop(&self) -> Result<(), String> {
        start_ui_loop()
    }
}

/// `/tmp/oos-ui.off` removed (one that is gone already is no failure).
#[cfg(target_os = "linux")]
fn remove_ui_marker() -> Result<(), String> {
    match std::fs::remove_file("/tmp/oos-ui.off") {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("/tmp/oos-ui.off: {}", e)),
        _ => Ok(()),
    }
}

/// `UI_LOOP` started again, in a session of its own.
#[cfg(target_os = "linux")]
fn start_ui_loop() -> Result<(), String> {
    std::process::Command::new("setsid")
        .arg(UI_LOOP)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("setsid {}: {}", UI_LOOP, e))
}

/// The unit's /oos for `reopen_data`: the kexec start's way back (`System`) and the restart into the mask ROM.
#[cfg(target_os = "linux")]
struct DataCard;

#[cfg(target_os = "linux")]
impl Reopen for DataCard {
    fn data_reopen(&self) -> Result<String, String> {
        oos_hal::fsutil::data_close("reopen")
    }
    fn unclean(&self) -> bool {
        Path::new(UNCLEAN).exists()
    }
    fn remount(&self) -> Result<(), String> {
        ran("mount -o remount,rw /oos", std::process::Command::new("mount").args(["-o", "remount,rw", "/oos"]).status())
    }
    fn open_marks(&self) {
        for m in CLOSING {
            let _ = std::fs::remove_file(m);
        }
    }
}

/// A command's exit: Err with its status when it did not succeed or did not start.
#[cfg(target_os = "linux")]
fn ran(what: &str, s: std::io::Result<std::process::ExitStatus>) -> Result<(), String> {
    match s {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{}: {}", what, s)),
        Err(e) => Err(format!("{}: {}", what, e)),
    }
}

/// Load the staged image and start it. Returns only after a failure, which leaves everything as before the install.
#[cfg(target_os = "linux")]
fn start_kexec(sp: &Path, mut s: update::Staged, f: kexec::Flags) {
    let short = update::short(&s.build).to_string();
    let lock = s.lock.take().expect("an executable handoff retains the update lock");
    let sys = System { lock: &lock, state: sp };
    // the way back (`back`), its failures told one by one; the combined error, if any, for the notice
    let undone = |event: &str, reopen: bool, stopped: Option<&Quiet>| match back(&sys, event, reopen, stopped, tell) {
        Ok(()) => String::new(),
        Err(e) => format!("; {}", e),
    };
    // stopped: None before oos-ui and the devices were stopped
    let undo = |why: &str, stopped: Option<&Quiet>| -> ! {
        let event = format!("kexec start of build {} failed ({}): nothing installed", short, why);
        let failed = undone(&event, stopped.is_some(), stopped);
        notice(&format!(
            "Update {}: the kexec start failed ({}); nothing installed, this build keeps running{}",
            short, why, failed
        ));
        std::process::exit(1)
    };
    let cmd = kexec::install_cmdline(&kexec::running_cmdline(), f, s.from_slot);
    // what the next start can read about this one (`kexec::evidence`): best effort, only on a mounted /oos
    let evidence = kexec::evidence::Evidence::for_state(sp);
    let kept = |failure: Option<String>| failure.iter().for_each(|m| tell(m));
    if let Some(e) = &evidence {
        kept(e.begin(&kexec::evidence::attempt(
            &short,
            s.kernel.len(),
            s.initrd.len(),
            s.tree.as_ref().map_or(0, Vec::len),
        )));
    }
    let loaded = match &s.tree {
        Some(t) => kexec::load_with_tree_kept(&s.kernel, &s.initrd, t, &cmd, |args, o| {
            let Some(e) = &evidence else { return };
            let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            kept(e.mark(
                &[
                    kexec::evidence::tool_flags(args),
                    format!("exit={}", o.status.code().map_or("signal".to_string(), |c| c.to_string())),
                ],
                Some(&out),
            ));
        }),
        None => kexec::load(&s.kernel, &s.initrd, &cmd),
    };
    if let Some(e) = &evidence {
        kept(e.mark(&[loaded.as_ref().map_or_else(|m| format!("load=failed: {}", m), |_| "load=ok".into())], None));
    }
    if let Err(e) = loaded {
        undo(&e, None);
    }
    drop(s);
    // the hardware watchdog from its kicker (`boot.watchdog = on`) before anything is stopped, pinged after each step
    // and last right before the jump: a kicker that does not let go, or a failed first ping, refuses the start here
    // with nothing changed; a later failed ping ends it like a failed jump
    let mut steps = Start { short: short.clone(), stopped: None, evidence };
    match kexec::watchdog::run(kexec::watchdog::System { signal }, &mut steps) {
        kexec::watchdog::Back::Refused(e) => undo(&e, None),
        // the FPGA link down before the next kernel reloads the FPGA; a driver that stays loaded refuses the kexec
        // start, and with the link half down this build cannot go on: it restarts warm, nothing installed
        kexec::watchdog::Back::Board(why) => {
            let failed =
                undone(&format!("kexec start of build {} refused ({}): nothing installed", short, why), false, None);
            drop(lock);
            let said = format!(
                "Update {}: the FPGA link could not be stopped for the kexec start ({}); nothing installed, restarting",
                short, why
            );
            let said = said + &failed;
            notice(&said);
            restart(&said)
        }
        kexec::watchdog::Back::Failed { why, released: false } => undo(&why, steps.stopped.as_ref()),
        kexec::watchdog::Back::Failed { why: e, released: true } => {
            // the FPGA link is down by now (`board_quiesce`): oos-ui cannot run on it again, a warm restart brings it
            // back. /oos may have gone read only for the jump: writable again first, or the mark stays and the next
            // start reports a hang (as it does after an unclean close, which leaves /oos read only, `reopen_data`)
            let failed =
                undone(&format!("kexec start of build {} failed ({}): nothing installed", short, e), true, None);
            let said =
                format!("Update {}: the kexec start failed ({}); nothing installed, restarting{}", short, e, failed);
            notice(&said);
            restart(&said)
        }
    }
}

/// The steps of a kexec start on the unit (`kexec::watchdog::Steps`); `stopped`: what `stop` stopped, for the undo.
#[cfg(target_os = "linux")]
struct Start {
    short: String,
    stopped: Option<Quiet>,
    /// the evidence of this start (`kexec::evidence`), None without a mounted /oos
    evidence: Option<kexec::evidence::Evidence>,
}

#[cfg(target_os = "linux")]
impl kexec::watchdog::Steps for Start {
    fn stop(&mut self) {
        tell(&format!("build {} loaded; restarting into it by kexec, where it installs itself", self.short));
        // under the update lock: a write of the start-up watcher (a rollback, the persist arm) finishes first, then
        // the watcher is stopped, so no card write runs into the restart
        stop_watcher();
        let ui = stop_ui();
        self.stopped = Some(quiesce(ui));
    }

    fn board(&mut self) -> Result<bool, String> {
        let released = board_quiesce()?;
        // the jump marker, while /oos is still writable: the checkpoint ping that follows this step comes after it, so
        // the close keeps its 7 s between the last two pings; a failure is told and nothing more, it never stops the jump
        if let Some(e) = &self.evidence {
            let lines = [format!("jump={}", kexec::evidence::stamp()), kexec::evidence::watchdog_now().to_string()];
            e.mark(&lines, None).iter().for_each(|m| tell(m));
        }
        Ok(released)
    }

    fn close(&mut self) {
        // The read-only lock descriptor keeps the staged slot protected across the remount and kexec start.
        // the kernel does not sync or unmount on kexec: the stick unmounted, everything synced, /oos read only
        match oos_hal::fsutil::data_close("close") {
            Ok(l) => out!("{}", l),
            Err(e) => {
                unsafe { libc::sync() };
                out!("warning: {}; synced", e);
            }
        }
    }

    // the watchdog's last ping after the jump's own sync, right before reboot(KEXEC): its age counts against the next
    // kernel's takeover (budget.rs); a failed ping refuses the jump
    fn jump(&mut self, last: impl FnOnce() -> Result<(), String>) -> String {
        kexec::start(last)
    }
}

/// Retry a failed orderly restart once with BusyBox's forced restart, as rcS does after an install. `said`: the
/// notice so far, which a failed restart keeps (`restart_notice`).
#[cfg(target_os = "linux")]
fn restart(said: &str) -> ! {
    let reboot = |force: bool| {
        let mut c = std::process::Command::new("reboot");
        if force {
            c.arg("-f");
        }
        c.status().is_ok_and(|s| s.success())
    };
    if let Some(n) = restart_notice(said, reboot) {
        notice(&n);
    }
    std::process::exit(1)
}

/// `reboot(false)`, then `reboot(true)` when that failed; when both failed, the notice: `said` (with the undo steps
/// that failed) and the request to power-cycle after it.
#[cfg(any(target_os = "linux", test))]
fn restart_notice(said: &str, mut reboot: impl FnMut(bool) -> bool) -> Option<String> {
    if reboot(false) || reboot(true) {
        return None;
    }
    Some(format!("{}; warm restart failed: power-cycle the scope, acquisition stays off", said))
}

/// The mark of a close that was not clean (`oos-data-close`, docs/boot.md "Closing the card").
#[cfg(target_os = "linux")]
const UNCLEAN: &str = "/tmp/oos-data.unclean";
/// The marks of a close under way: oos-usb mounts no stick while the first is there, the second is its answer.
#[cfg(target_os = "linux")]
const CLOSING: [&str; 2] = ["/tmp/oos-closing", "/tmp/oos-usb.closed"];

/// What `reopen_data` does on the system: the unit's commands and files (`System`), a fake in `undo_tests.rs`.
#[cfg(any(target_os = "linux", test))]
trait Reopen {
    /// `oos-data-close reopen`: its line, or its line as the error.
    fn data_reopen(&self) -> Result<String, String>;
    /// The close was not clean: `/tmp/oos-data.unclean` is there.
    fn unclean(&self) -> bool;
    /// `mount -o remount,rw /oos`.
    fn remount(&self) -> Result<(), String>;
    /// The closing marks removed: oos-usb mounts a stick again.
    fn open_marks(&self);
}

/// /oos writable again after `data_close("close")`: by `oos-data-close reopen`, or by a remount when that failed for
/// another reason than an unclean close; the remount removes the closing marks as the reopen does. After an unclean
/// close nothing makes /oos writable: Err says so and the step is reported; /oos stays read only until the next
/// start, the marks stay, and the next start reports the close (and the kexec mark this leaves in the state).
#[cfg(any(target_os = "linux", test))]
fn reopen_data(r: &impl Reopen) -> Result<(), String> {
    let e = match r.data_reopen() {
        Ok(_) => return Ok(()),
        Err(e) => e,
    };
    if r.unclean() {
        return Err(format!("{}; /oos stays read only until the next start, which reports it", e));
    }
    out!("warning: {}", e);
    r.remount().map_err(|m| format!("{}; {}", e, m))?;
    r.open_marks();
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn start_kexec(sp: &Path, s: update::Staged, _: kexec::Flags) {
    let build = s.build.clone();
    drop(s);
    let _ = update::kexec_clear(sp, "kexec runs on the unit only");
    die(&format!("kexec start of build {}: on the unit only", build));
}

/// The kernel takes the image for a kexec start (CPUs can go offline, the Image header is accepted).
#[cfg(target_os = "linux")]
fn kexec_check(a: &Args) {
    let f = a.rest.get(1).unwrap_or_else(|| die("kexec-check FILE.oosupd"));
    let p = read_file(f);
    let keys = update::trusted_keys();
    // the image kind too, before anything is loaded: a package from before packages named their way of starting can
    // carry the stock target with an image for U-Boot
    let (h, img) = update::check_package(&p, &keys, card::Backend::of_board_file()).unwrap_or_else(|e| die(&e));
    let (k, rd, dt) = kexec::parts(img).unwrap_or_else(|e| die(&e));
    let key = keys.iter().find(|k| pkg::key_id(k) == h.manifest.key).unwrap_or_else(|| die("no key"));
    let _lock = update::lock(&state_path(a)).unwrap_or_else(|e| die(&e));
    let mut card = open_card(a, false);
    let state = State::load(&state_path(a)).unwrap_or_else(|e| die(&e.to_string()));
    let from_slot = match kexec::staged::eligible(&mut card, &state, &h.manifest, key) {
        Ok(()) => true,
        Err(why) => {
            tell(&format!("not staged ({}): checking the whole-package handoff", why));
            false
        }
    };
    let initrd = if from_slot {
        kexec::staged::initrd(rd, &p[..h.data_offset], key, dt)
    } else {
        kexec::initrd(rd, &p, key, dt)
    };
    let cmd = kexec::install_cmdline(&kexec::running_cmdline(), kexec::Flags::default(), from_slot);
    if kexec::loaded() {
        die("a kexec kernel is loaded already: left alone");
    }
    let t = std::time::Instant::now();
    if let Some(w) =
        preflight_load(k.len(), initrd.len(), from_slot, || kexec::load(k, &initrd, &cmd)).unwrap_or_else(|e| die(&e))
    {
        tell(&w);
    }
    let ok = kexec::loaded();
    let ms = t.elapsed().as_millis();
    kexec::unload().unwrap_or_else(|e| die(&e));
    let tree = match std::fs::read(kexec::BOOTED_DT) {
        Ok(b) if b == dt => "the same as the running one",
        Ok(_) if Path::new(kexec::TOOL).exists() => {
            "DIFFERS from the running one (the kexec start tries the new one, with kexec-tools)"
        }
        Ok(_) => "DIFFERS from the running one (install needs --new-dt)",
        Err(_) => "running one unknown",
    };
    out!(
        "build {}: kernel {} bytes, initramfs {} bytes loaded in {} ms ({}), unloaded again; announced 'trial kexec': {}; device tree {}",
        update::short(&h.manifest.build),
        k.len(),
        initrd.len(),
        ms,
        if ok { "kexec_loaded 1" } else { "kexec_loaded NOT 1" },
        kexec::announced(&h.manifest),
        tree
    );
    out!("command line: {}", cmd);
    if !ok || kexec::loaded() {
        die("unexpected kexec_loaded state");
    }
}

/// Apply the install payload policy before the diagnostic invokes its loader.
#[cfg(any(target_os = "linux", test))]
fn preflight_load(
    kernel: usize,
    initrd: usize,
    from_slot: bool,
    load: impl FnOnce() -> Result<(), String>,
) -> Result<Option<String>, String> {
    let warning = kexec::budget::judge(kexec::budget::payload(kernel, initrd, 0)?, from_slot)?;
    load()?;
    Ok(warning)
}

#[cfg(not(target_os = "linux"))]
fn kexec_check(_: &Args) {
    die("kexec-check runs on the unit only");
}

/// The process name of `UI_LOOP` (and of its timer).
#[cfg(target_os = "linux")]
const UI_LOOP_NAME: &str = "oos-ui-loop";

/// How oos-ui ran before `stop_ui`, so that a start that did not come puts back just that (`restore_ui`, `back`).
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UiBefore {
    /// `/tmp/oos-ui.off` was there: rcS's loop was kept off by hand, and the marker stays
    off: bool,
    /// rcS's oos-ui loop ran
    looped: bool,
}

#[cfg(any(target_os = "linux", test))]
impl UiBefore {
    /// What is put back: (take the stop marker away, start rcS's loop again).
    fn restore(self) -> (bool, bool) {
        (!self.off, !self.off && self.looped)
    }
}

/// oos-ui and its loop off for a kexec start or a restart: no restart, no transfer of the acquisition hardware in
/// flight. The loop is stopped too: one that waits before a slower restart has no oos-ui to stop, and would start one
/// next to the loop that a start that did not come launches again. An oos-ui started by hand is stopped too, and not
/// started again (its arguments are not known). Returns how oos-ui ran before.
#[cfg(target_os = "linux")]
fn stop_ui() -> UiBefore {
    let off = Path::new("/tmp/oos-ui.off").exists();
    let _ = std::fs::write("/tmp/oos-ui.off", "");
    let loops = || oos_hal::procs::pids_where(|p| oos_hal::procs::comm_is(p, UI_LOOP_NAME)).unwrap_or_default();
    let looped = !loops().is_empty();
    let find = || {
        let mut pids = loops();
        pids.extend(ui_pid(None));
        pids
    };
    if !stop_all(find, signal, || std::thread::sleep(std::time::Duration::from_millis(100))) {
        tell("oos-ui or oos-ui-loop still runs after 5 s");
    }
    UiBefore { off, looped }
}

/// oos-ui as it was before `stop_ui`, after a restart that did not come; a step that fails is told.
#[cfg(target_os = "linux")]
fn restore_ui(before: UiBefore) {
    let (unmark, again) = before.restore();
    if unmark {
        remove_ui_marker().unwrap_or_else(|e| tell(&e));
    }
    if again {
        start_ui_loop().unwrap_or_else(|e| tell(&e));
    }
}

/// Signals every process `find` lists, TERM for 30 rounds of `pause`, then KILL, for at most 50 rounds. The loop ends
/// on TERM at once in its wait before a start, and after oos-ui otherwise. True when `find` lists none any more.
#[cfg(any(target_os = "linux", test))]
fn stop_all(mut find: impl FnMut() -> Vec<u32>, mut kill: impl FnMut(u32, i32), mut pause: impl FnMut()) -> bool {
    for i in 0..50 {
        let pids = find();
        if pids.is_empty() {
            return true;
        }
        for pid in pids {
            kill(pid, if i < 30 { libc::SIGTERM } else { libc::SIGKILL });
        }
        pause();
    }
    find().is_empty()
}

/// The steps of the restart into the mask ROM, apart so that the tests can run them without a unit.
#[cfg(any(target_os = "linux", test))]
trait MaskromSteps {
    /// a start-up watcher (`oos-update watch`) judges this start
    fn judging(&mut self) -> bool;
    fn stop_ui(&mut self) -> UiBefore;
    /// `oos-data-close close`: its line, or its error
    fn close(&mut self) -> Result<String, String>;
    /// the restart: returns only when the kernel refused it
    fn restart(&mut self) -> String;
    /// /oos writable again (`reopen_data`)
    fn reopen(&mut self) -> Result<(), String>;
    fn restore_ui(&mut self, before: UiBefore);
    fn say(&mut self, line: &str);
}

/// Restart into the mask ROM; returns only when it did not happen, with why, everything as before (a /oos that could
/// not be made writable again is named). A start that is still being judged is left alone (stopping oos-ui would count
/// as its failure), and without a closed /oos there is no restart. A close that failed has begun all the same (the
/// closing mark that keeps oos-usb from mounting a stick, perhaps the stick unmounted, perhaps /oos read only), so it
/// is undone like a refused restart, by `reopen` and with its limits: after an unclean close /oos stays as it is.
#[cfg(any(target_os = "linux", test))]
fn restart_to_maskrom(s: &mut impl MaskromSteps) -> String {
    if s.judging() {
        return "the start-up watcher still judges this start (oos-update watch, at most 180 s after it): not restarted"
            .into();
    }
    let ui = s.stop_ui();
    // a reopen that failed is named
    let named = |r: Result<(), String>| r.err().map_or(String::new(), |r| format!("; reopen /oos: {}", r));
    match s.close() {
        Ok(l) => s.say(&l),
        Err(e) => {
            let reopened = named(s.reopen());
            s.restore_ui(ui);
            return format!("/oos not closed ({}): not restarted{}", e, reopened);
        }
    }
    s.say("restarting into the mask ROM: the scope waits for a host on its USB device port, a power cycle leaves it");
    let e = s.restart();
    let reopened = named(s.reopen());
    s.restore_ui(ui);
    format!("the restart into the mask ROM failed ({}): this build keeps running{}", e, reopened)
}

/// Restart into the boot ROM's USB download (`restart::MASKROM`): a host then starts an image over the USB device
/// port. Refused when the running kernel does not have the mode, where the restart would be an ordinary one, and
/// while the start-up watcher judges this start. Under the update lock when /oos is mounted, so no install, rollback
/// or confirmation writes the card into the restart; oos-ui stopped and /oos closed as for a kexec start. Whatever
/// stops it before the restart puts back what ran before.
fn maskrom(a: &Args) {
    let modes = PathBuf::from(a.val("--modes").unwrap_or(restart::MODES));
    restart::offered(&modes, restart::MASKROM).unwrap_or_else(|e| die(&e));
    if !a.flag("--execute") {
        out!("dry run: --execute stops oos-ui, closes /oos and restarts into the mask ROM's USB download");
        return;
    }
    let _lock = data_mounted(a).then(|| update::lock(&state_path(a)).unwrap_or_else(|e| die(&e)));
    on_unit_to_maskrom();
}

#[cfg(target_os = "linux")]
fn on_unit_to_maskrom() {
    struct Unit;
    impl MaskromSteps for Unit {
        fn judging(&mut self) -> bool {
            !watcher_pids().is_empty()
        }
        fn stop_ui(&mut self) -> UiBefore {
            stop_ui()
        }
        fn close(&mut self) -> Result<String, String> {
            oos_hal::fsutil::data_close("close")
        }
        fn restart(&mut self) -> String {
            restart::to_mode(restart::MASKROM)
        }
        fn reopen(&mut self) -> Result<(), String> {
            reopen_data(&DataCard)
        }
        fn restore_ui(&mut self, before: UiBefore) {
            restore_ui(before);
        }
        fn say(&mut self, line: &str) {
            tell(line);
        }
    }
    die(&restart_to_maskrom(&mut Unit));
}

#[cfg(not(target_os = "linux"))]
fn on_unit_to_maskrom() {
    die("the restart into the mask ROM runs on the unit only");
}

/// The start-up watchers (`oos-update watch`) running, other than this process.
#[cfg(target_os = "linux")]
fn watcher_pids() -> Vec<u32> {
    let me = std::process::id();
    let is_watcher = |pid: u32| {
        let cmd = std::fs::read(format!("/proc/{}/cmdline", pid)).unwrap_or_default();
        let args: Vec<&[u8]> = cmd.split(|&b| b == 0).collect();
        pid != me && args.first().is_some_and(|a0| a0.ends_with(b"oos-update")) && args.get(1) == Some(&&b"watch"[..])
    };
    oos_hal::procs::pids_where(is_watcher).unwrap_or_default()
}

/// The start-up watcher (`oos-update watch`) of this start: stopped before a kexec start (called with the lock held).
#[cfg(target_os = "linux")]
fn stop_watcher() {
    watcher_pids().into_iter().for_each(|p| signal(p, libc::SIGKILL));
}

/// Sends `sig` to `pid`; a process that is gone already is no error here.
#[cfg(target_os = "linux")]
fn signal(pid: u32, sig: i32) {
    unsafe { libc::kill(pid as i32, sig) };
}

/// rcS, in the start by kexec: this kernel reached rcS and found the card and /oos. Now the package is installed for
/// real. The kexec start is no trial start (its device tree and loader path are the old build's, the display comes up
/// from another state): the next ordinary start is the first one. True only after an install with OOS armed.
fn finish_kexec(a: &Args, p: &Path, f: kexec::Flags) -> bool {
    // the kernel reached rcS and found /oos: told first, before any read of the package can fail
    if let Some(e) = kexec::evidence::Evidence::for_state(p) {
        e.arrived(&kexec::evidence::stamp()).iter().for_each(|m| tell(m));
    }
    let from_slot = kexec::receive(&kexec::running_cmdline()).is_some_and(|(_, slot)| slot);
    let file = if from_slot { kexec::staged::HEADER_FILE } else { kexec::PACKAGE };
    let pk = if from_slot {
        use std::io::Read;
        let mut header = Vec::new();
        match std::fs::File::open(file).and_then(|f| f.take((pkg::MAX_HEADER + 1) as u64).read_to_end(&mut header)) {
            Ok(_) => header,
            Err(e) => {
                notice(&format!("staged header: {}", e));
                return false;
            }
        }
    } else {
        read_file(file)
    };
    let build = update::running_build().unwrap_or_default();
    let short = update::short(&build).to_string();
    let _ = std::fs::write(
        "/dev/tty1",
        format!("\nUpdate {}: started by kexec, installing it. Do not power off.\n", short),
    );
    tell(&format!("build {} started by kexec: kernel, card and /oos work; installing it", short));
    // where the previous kernel put the initramfs, for a damaged package
    let at = |n: &str| {
        std::fs::read(format!("/proc/device-tree/chosen/linux,{}", n))
            .ok()
            .map(|b| b.iter().fold(0u64, |a, &x| a << 8 | x as u64))
    };
    if let (Some(a0), Some(a1)) = (at("initrd-start"), at("initrd-end")) {
        tell(&format!("initramfs at {:#x}..{:#x}", a0, a1));
    }
    // the running build verified the package; this build may trust other keys (a key change by update)
    let mut keys = update::trusted_keys();
    if let Some(k) = (!from_slot)
        .then(|| std::fs::read_to_string(kexec::KEY_FILE).ok())
        .flatten()
        .and_then(|t| update::hash::unhex(t.trim()))
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
    {
        keys.push(k);
    }
    let opt = InstallOpt { execute: true, downgrade: f.downgrade, force: f.force };
    let mut c = open_card(a, true);
    let result = if from_slot {
        kexec::staged::install(&mut c, p, &pk, &build, &keys, &opt)
    } else {
        update::install(&mut c, p, &pk, &keys, &opt)
    };
    let done = match result {
        Ok(r) => {
            r.lines.iter().for_each(|l| out!("{}", l));
            if !r.written {
                let _ = update::kexec_clear(p, &format!("started build {} by kexec: nothing to install", short));
            }
            r.written
        }
        Err(e) => {
            // settled from the card, not from the error text (`kexec::staged::settle_failed_install`), for the build
            // the handoff's signed header names: the one its mark and a cut install recorded in the state (the
            // running build when the header does not verify, which ends the install before anything is written)
            let named = pkg::verify_header(&pk, &keys).map_or_else(|_| build.clone(), |h| h.manifest.build);
            let m = kexec::staged::settle_failed_install(p, &named, &e, || Ok(c));
            notice(&m);
            // kept in RAM until the next start: what damaged it shows in the bytes
            tell(&format!("the handoff stays at {} until the next start", file));
            return false;
        }
    };
    drop(pk);
    let _ = std::fs::remove_file(file);
    if !done {
        return false;
    }
    match c.starts_oos() {
        Ok(true) => {}
        other => {
            let why = other.map_or_else(|e| e, |_| "OOS is not armed".into());
            notice(&format!("Update installed, but automatic restart refused: {}", why));
            return false;
        }
    }
    notice(&format!(
        "Update {} installed after its kexec start. rcS restarts into its trial start (with update.warm_restart = off: power-cycle into it); it confirms itself about 20 s after the start-up",
        short
    ));
    true
}

/// The device tree section of the image the loader started, for a later kexec start (`kexec::BOOTED_DT`): in an
/// ordinary start `recovery` (nothing has written it yet), in a kexec start the tree the previous start passed on.
fn keep_booted_tree(a: &Args, kexec_start: bool) {
    let dt = if kexec_start {
        std::fs::read(kexec::DT_FILE).ok()
    } else {
        // Tree preservation must not prevent reconciliation or trial counting when the card is unavailable.
        let mut c = match try_open_card(a, false) {
            Ok(c) => c,
            Err(e) => {
                tell(&format!("could not keep this start's device tree: {}", e));
                return;
            }
        };
        // the header page and the tree only: no hashing of the whole image at every start
        let lba = card::Region::Recovery.lba();
        c.read(lba, 2048).ok().and_then(|h| kexec::tree_at(&h)).and_then(|(off, len)| {
            let first = off / card::SECTOR as usize;
            let skip = off % card::SECTOR as usize;
            let b = c
                .read(lba + first as u64, (skip + len).div_ceil(card::SECTOR as usize) * card::SECTOR as usize)
                .ok()?;
            Some(b[skip..skip + len].to_vec())
        })
    };
    match dt {
        Some(d) => {
            let _ = std::fs::write(kexec::BOOTED_DT, d);
        }
        None => tell("the device tree of this start is unknown: an update needs a power-cycle first or --new-dt"),
    }
}

fn image_identity(st: &State, region: card::Region, len: u64, sha: Option<[u8; 32]>) -> String {
    let matches = |e: &&update::Entry| sha.map_or(e.len == len, |hash| e.sha256 == hash);
    let prefix = if sha.is_some() { "" } else { "same size as " };
    if let Some(e) = st.staged.as_ref().filter(|e| region == card::Region::Slot && matches(e)) {
        return format!("{}staged candidate build {}", prefix, e.build);
    }
    // recovery is the installed build or untracked: the rollback image there is the state's only once a start or a
    // rollback took it as installed (docs/update.md, "Recovery check at start")
    let known: &[&Option<update::Entry>] =
        if region == card::Region::Recovery { &[&st.current] } else { &[&st.current, &st.previous] };
    known
        .iter()
        .copied()
        .filter_map(Option::as_ref)
        .find(matches)
        .map_or("untracked".to_string(), |e| format!("{}build {}", prefix, e.build))
}

fn status(a: &Args) {
    let mut c = open_card(a, false);
    let p = state_path(a);
    let st = match State::load(&p) {
        Ok(s) => s,
        Err(e) => {
            // not "no trial": the values below are defaults then
            out!("state        UNREADABLE ({}): {}; is /oos mounted?", p.display(), e);
            State::default()
        }
    };
    if !c.backend.has_stock() {
        // no stock system and no boot magic: `boot` is no region of this card
        out!("boot         card of our own, U-Boot (next power-on: OOS; oos-rollback after starts that did not reach rcS)");
    } else {
        match c.boot_magic() {
            Ok(m) => out!(
                "boot magic   {} ({})",
                String::from_utf8_lossy(&m),
                match &m {
                    b"OOSK" => "next power-on: OOS",
                    b"KRNL" => "next power-on: stock Android",
                    _ => "unexpected",
                }
            ),
            Err(e) => out!("boot magic   unreadable: {}", e),
        }
    }
    if let Err(e) = c.check_layout() {
        out!("layout       {}", e);
    }
    for r in [card::Region::Recovery, card::Region::Slot] {
        match c.header(r) {
            Ok(Some(h)) if a.flag("--quick") => {
                let known = image_identity(&st, r, h.len as u64, None);
                out!(
                    "{:<12} '{}', {} bytes, {}, loader id {}",
                    if r == card::Region::Recovery { "recovery" } else { "rollback" },
                    h.name,
                    h.len,
                    known,
                    &hex(&h.id)[..16]
                );
            }
            Ok(Some(h)) => {
                let (b, sha) = c.read_image(r, h.len).unwrap_or_else(|e| die(&e.to_string()));
                let ok = card::check_image(&b).map_or_else(|e| format!("DAMAGED: {}", e), |_| "loader id ok".into());
                let known = image_identity(&st, r, h.len as u64, Some(sha));
                out!(
                    "{:<12} '{}', {} bytes, {}, {}, sha256 {}",
                    if r == card::Region::Recovery { "recovery" } else { "rollback" },
                    h.name,
                    h.len,
                    known,
                    ok,
                    &hex(&sha)[..16]
                );
            }
            Ok(None) => out!("{:<12} no image", if r == card::Region::Recovery { "recovery" } else { "rollback" }),
            Err(e) => out!("{:?}: unreadable: {}", r, e),
        }
    }
    match st.trial {
        Some(n) => out!("trial        on trial, {} start(s) without confirmation", n),
        None => out!("trial        none"),
    }
    if c.backend.has_stock() {
        out!("mode         {}", if st.persist { "persist" } else { "oneshot" });
    } else {
        out!("mode         none: {}", NO_STOCK);
    }
    if let Some(e) = &st.current {
        out!("release      {}", release_of(e));
    }
    if let Some(e) = &st.staged {
        out!("staged       build {} (candidate, not rollback)", e.build);
    }
    if let Some(n) = st.kexec_payload {
        out!("kexec bytes  {}", n);
    }
    if let Some(t) = kexec::evidence::Evidence::for_state(&p).and_then(|e| e.newest()) {
        out!("last kexec   {}", kexec::evidence::describe(&t, &kexec::evidence::boot()));
    }
    if !st.event.is_empty() {
        out!("last event   {}", st.event);
    }
    if let Ok(b) = std::fs::read_to_string("/etc/oos-build") {
        out!("running      {}", b.trim());
    }
    let b = card::Backend::of_board_file();
    out!("takes        packages for '{}' (started by {})", pkg::target(b), b.describe());
    out!("trusted keys {}", update::trusted_keys().iter().map(|k| hex(&pkg::key_id(k))).collect::<Vec<_>>().join(", "));
    out!("release keys {}", update::release_keys().iter().map(|k| hex(&pkg::key_id(k))).collect::<Vec<_>>().join(", "));
}

/// What the state says about the provenance of the image in recovery (ADR 0106).
fn release_of(e: &update::Entry) -> String {
    e.release
        .as_ref()
        .map_or("not a checked release".into(), |t| format!("{} of dekajoule/oos (checked at install)", t))
}

fn boot(a: &Args, mut report: impl FnMut(&str), keep_tree: impl FnOnce(&Args, bool)) {
    let p = state_path(a);
    let source = kexec::receive(&kexec::running_cmdline());
    let word = source.map(|(flags, _)| flags);
    let kx = source
        .filter(|(_, slot)| Path::new(if *slot { kexec::staged::HEADER_FILE } else { kexec::PACKAGE }).exists())
        .map(|(flags, _)| flags);
    keep_tree(a, word.is_some());
    if !p.parent().is_some_and(|d| d.exists()) {
        if kx.is_some() {
            report("Update started by kexec, but /oos is not there: not installed. The next power-on starts the previous build");
        }
        return; // no update state yet
    }
    match kx {
        // not a trial start: a failed install, or the install whose trial begins at the next ordinary start
        Some(f) => {
            if finish_kexec(a, &p, f) {
                std::process::exit(10); // rcS restarts before acquisition unless update.warm_restart = off
            }
            return;
        }
        None if word.is_some() => {
            let m = "Update started by kexec, but its package did not arrive: not installed";
            let _ = update::kexec_clear(&p, m);
            report(m);
            return;
        }
        None => {
            // nothing here ends the start: it is counted below whatever the reconciliation found (the card is opened
            // only when a kexec install is pending)
            // a failed reconciliation keeps the mark for the next start: `kexec_missed` would clear it and report a
            // missed install while the new build may run on trial
            match kexec::staged::reconcile(&p, || try_open_card(a, true)) {
                Ok(r) => {
                    r.lines.iter().for_each(|l| tell(l));
                    match update::kexec_missed(&p, false) {
                        Ok(Some(m)) => report(&m),
                        Ok(None) => {}
                        Err(e) => tell(&e),
                    }
                }
                Err(f) if f.pending => report(&format!("update reconciliation failed: {}", f.why)),
                Err(f) => tell(&format!("update reconciliation: {}", f.why)),
            }
            // outside a kexec install: what recovery holds against the state (only the state is written; a failure
            // keeps the state as it was, and the start goes on)
            match try_open_card(a, false).and_then(|mut c| update::reconcile::recovery(&mut c, &p)) {
                Ok(Some(m)) => tell(&format!("update state: {}", m)),
                Ok(None) => {}
                Err(e) => tell(&format!("checking the update state against recovery: {}", e)),
            }
        }
    }
    let running = update::running_build();
    match update::boot_started(&p, running.as_deref()) {
        Ok(update::Boot::NoTrial) => {}
        Ok(update::Boot::Trial(n)) => {
            tell(&format!("build {} on trial (start {})", update::short(running.as_deref().unwrap_or("?")), n))
        }
        Ok(update::Boot::Dropped(m)) => tell(&m),
        Ok(update::Boot::Rollback) => {
            // on the panel: nothing else shows yet, and a power-cycle in this write is what must not happen
            let _ = std::fs::write(
                "/dev/tty1",
                "\nUpdate not confirmed: restoring the previous build. Do not power off.\n",
            );
            let mut c = open_card(a, true);
            match update::rollback(&mut c, &p, "it started a second time without having been confirmed", true, None) {
                Ok(r) => {
                    r.lines.iter().for_each(|l| out!("{}", l));
                    let st = State::load(&p).unwrap_or_default();
                    report(&format!("Update {}. Power-cycle the scope to start the restored build.", st.event));
                }
                Err(e) => report(&format!("Update on trial did not confirm, rollback FAILED: {}", e)),
            }
        }
        Err(e) => tell(&e),
    }
}

/// The oos-ui process: the one followed so far while it lives (a child that oos-ui forks is "oos-ui" until its exec),
/// else the oldest one.
#[cfg(target_os = "linux")]
fn ui_pid(keep: Option<u32>) -> Option<u32> {
    let is_ui = |pid: u32| oos_hal::procs::comm_is(pid, "oos-ui");
    if let Some(k) = keep.filter(|&k| is_ui(k)) {
        return Some(k);
    }
    oos_hal::procs::pids_where(is_ui)?.into_iter().min()
}

#[cfg(target_os = "linux")]
fn watch(a: &Args) {
    use update::{Health, Verdict};
    let p = state_path(a);
    let status = a.val("--status").unwrap_or("/tmp/oos-boot.status").to_string();
    let autoacq = Path::new("/etc/oos-autoacq").exists();
    // the verdict is about the image that runs now: the state as it was at this start, applied only if unchanged
    let st0 = State::load(&p).unwrap_or_default();
    // a kexec start says nothing about a power-on (device tree, loader, display state): neither confirm nor roll back.
    // The next power-on is the trial start (the install armed OOS for it). Without an install, persist mode arms OOS
    // again (oos-oneshot disarmed it at rcS).
    if kexec::flags(&kexec::running_cmdline()).is_some() {
        tell("kexec start: not judged, the next power-on is the trial start");
        if st0.persist && st0.trial.is_none() {
            let mut c = open_card(a, true);
            match update::arm_checked(&mut c, &p) {
                Ok(true) => tell("persist mode: OOS armed for the next power-on"),
                Ok(false) => {}
                Err(e) => tell(&format!("persist mode: {}", e)),
            }
        }
        return;
    }
    let running = update::running_build();
    let trial_sha = st0
        .current
        .as_ref()
        .filter(|c| st0.trial.is_some() && running.as_deref() == Some(c.build.as_str()))
        .map(|c| c.sha256);
    let card_trial = cardmode::trial_start(&kexec::running_cmdline());
    let mut card_verdict = None;
    let t0 = std::time::Instant::now();
    let (mut pid, mut since, mut restarts, mut seen) = (None::<u32>, 0.0f64, 0u32, false);
    let verdict = loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let now = t0.elapsed().as_secs_f64();
        if Path::new("/tmp/oos-ui.off").exists() {
            tell("oos-ui stopped by hand (/tmp/oos-ui.off): start not judged, trial left open (oos-update confirm)");
            return;
        }
        let cur = ui_pid(pid);
        if cur != pid {
            if cur.is_some() {
                if seen {
                    restarts += 1;
                }
                seen = true;
                since = now;
            }
            pid = cur;
        }
        let startup_done = !autoacq
            || std::fs::read_to_string(&status)
                .is_ok_and(|t| t.lines().any(|l| matches!(l.split('\t').nth(1), Some("end") | Some("abort"))));
        let h = Health {
            elapsed: now,
            ui_restarts: restarts,
            ui_up: if pid.is_some() { now - since } else { 0.0 },
            startup_done,
        };
        match update::judge(&h) {
            Verdict::Wait => continue,
            // a card trial waits for the card's timing too (`judge_trial`: unknown at the timeout is bad)
            v => {
                if card_trial && card_verdict.is_none() {
                    match cardmode::judge_trial(&card_report(), &h) {
                        Verdict::Wait => continue,
                        c => card_verdict = Some(c),
                    }
                }
                break v;
            }
        }
    };
    if let Some(v) = card_verdict {
        card_finish(&p, &v);
    }
    let st = st0;
    match verdict {
        Verdict::Good => {
            if trial_sha.is_some() {
                match update::confirm(&p, trial_sha) {
                    Ok(true) => tell(&format!(
                        "build {} confirmed (trial passed)",
                        st.current.as_ref().map_or("?", |c| update::short(&c.build))
                    )),
                    Ok(false) => tell("start was good, but the update state changed meanwhile: nothing confirmed"),
                    Err(e) => tell(&e),
                }
            }
            if st.persist {
                let mut c = open_card(a, true);
                match update::arm_checked(&mut c, &p) {
                    Ok(true) => tell("persist mode: OOS armed for the next power-on"),
                    Ok(false) => {}
                    Err(e) => tell(&format!("persist mode: {}", e)),
                }
            }
        }
        Verdict::Bad(why) => {
            if trial_sha.is_some() && st.previous.is_some() {
                let mut c = open_card(a, true);
                match update::rollback(&mut c, &p, &why, true, trial_sha) {
                    Ok(r) => {
                        r.lines.iter().for_each(|l| out!("{}", l));
                        let prev = st.previous.as_ref().map_or("?", |e| update::short(&e.build));
                        notice(&format!(
                            "Update {} failed its first start ({}). Build {} restored: power-cycle the scope.",
                            st.current.as_ref().map_or("?", |c| update::short(&c.build)),
                            why,
                            prev
                        ));
                    }
                    Err(e) => notice(&format!("Update failed its first start ({}), rollback FAILED: {}", why, e)),
                }
            } else {
                tell(&format!("start not clean ({}); OOS not armed again, the next power-on boots stock", why));
            }
        }
        Verdict::Wait => unreachable!(),
    }
}

#[cfg(not(target_os = "linux"))]
fn watch(_: &Args) {
    die("watch runs on the unit only");
}

/// The boot card now, the kernel log read with `dmesg` when `ios` cannot be read.
#[cfg(target_os = "linux")]
fn card_report() -> oos_hal::bootcard::Report {
    use oos_hal::bootcard::{self, Report};
    let controller = oos_hal::target::ACTIVE.card_controller;
    bootcard::read(Path::new("/sys/class/mmc_host"), Path::new("/sys/kernel/debug"), controller, |name, max| {
        match std::process::Command::new("dmesg").output() {
            Ok(o) if o.status.success() => bootcard::from_log(&String::from_utf8_lossy(&o.stdout), name, max),
            _ => Report { max, ..Report::UNKNOWN },
        }
    })
}

/// The card trial's verdict into its receipt, under the update lock.
#[cfg(target_os = "linux")]
fn card_finish(p: &Path, v: &update::Verdict) {
    let done = update::lock(p).and_then(|_l| cardmode::finish(&cardmode::receipt_path(p), v));
    match (done, v) {
        (Err(e), _) => tell(&format!("card trial: {}", e)),
        (Ok(()), update::Verdict::Bad(why)) => notice(&format!(
            "Card trial in SDR104 failed ({}); after {} failed trials of a build its starts stay at high speed",
            why,
            cardmode::ATTEMPTS
        )),
        (Ok(()), _) => tell("card trial: SDR104 negotiated and the start was stable"),
    }
}

/// rcS, early, before the watchdog and the board start-up (docs/boot.md, "The SDR104 trial receipt"): what a trial
/// left, then whether this start tries SDR104. A trial loads the running image from recovery (only the one the update
/// state names) with the UHS settings in its device tree, writes its receipt durably and restarts into it by kexec;
/// recovery stays the high-speed image; the boot selection stays at stock (one-shot), so after a hung trial the stock
/// Android starts first and OOS, started again from it, runs at high speed. Returns when the start stays at high speed.
#[cfg(target_os = "linux")]
fn card(a: &Args) {
    use cardmode::{Setting, Start};
    let p = state_path(a);
    let cmd = kexec::running_cmdline();
    if !p.parent().is_some_and(|d| d.exists()) || cardmode::trial_start(&cmd) {
        return;
    }
    let setting = Setting::of(a.val("--setting"));
    let policy = cardmode::Policy::default();
    let rp = cardmode::receipt_path(&p);
    let lock = match update::lock(&p) {
        Ok(l) => l,
        Err(e) => return tell(&format!("card trial: {}: at high speed", e)),
    };
    match cardmode::on_next_hs_start(&rp, setting, policy) {
        Ok(Some(m)) => notice(&m),
        Ok(None) => {}
        Err(e) => tell(&format!("card trial: {}", e)),
    }
    if setting == Setting::Hs {
        return;
    }
    let st = match State::load(&p) {
        Ok(st) if !cardmode::update_trial_open(&st) => st,
        Ok(_) => return tell("card trial: an update is under way: at high speed"),
        Err(e) => return tell(&format!("card trial: reading the update state: {}: at high speed", e)),
    };
    let Some(running) = update::running_build() else { return tell("card trial: the running build is not known") };
    // the decision as far as it does not need the trial's tree: a start that stays at high speed reads no image
    let offered = oos_hal::bootcard::Report {
        max: Some(oos_hal::bootcard::Timing::Sdr104),
        ..oos_hal::bootcard::Report::UNKNOWN
    };
    match cardmode::decide_start(setting, &cardmode::load(&rp), &running, false, &offered, policy) {
        Start::Trial { .. } => {}
        Start::Refuse(m) => return tell(&format!("card trial: {}", m)),
        Start::StayHs => return,
    }
    let (sha, max) = match card_load(a, &st, &running, &cmd) {
        Ok(x) => x,
        Err(e) => return tell(&format!("card trial: {}: at high speed", e)),
    };
    let report = oos_hal::bootcard::Report { max: Some(max), ..oos_hal::bootcard::Report::UNKNOWN };
    let attempt = match cardmode::begin(&rp, setting, &running, sha, false, &report, policy) {
        Start::Trial { attempt } => attempt,
        other => {
            if let Start::Refuse(m) = other {
                tell(&format!("card trial: {}", m));
            }
            let _ = kexec::unload();
            return;
        }
    };
    tell(&format!("card trial {}: restarting into SDR104 by kexec", attempt));
    // the kernel does not sync or unmount on kexec
    if let Err(e) = oos_hal::fsutil::data_close("close") {
        out!("warning: {}; synced", e);
    }
    let failed = kexec::start(|| Ok(()));
    // still here: the jump failed; /oos writable again, and the trial counts as a bad one
    let reopened = oos_hal::fsutil::data_close("reopen").map(drop);
    let marked = reopened.and_then(|()| cardmode::finish(&rp, &update::Verdict::Bad(failed.clone())));
    drop(lock);
    notice(&format!("Card trial {}: the kexec start failed ({}): at high speed", attempt, failed));
    if let Err(e) = marked {
        tell(&format!("card trial: {}", e));
    }
}

/// The trial start loaded for kexec: the running image from recovery with the trial's device tree. Loaded before the
/// receipt: a load that fails leaves nothing to count. Its SHA-256 and the maximum the tree offers.
#[cfg(target_os = "linux")]
fn card_load(a: &Args, st: &State, running: &str, cmd: &str) -> Result<([u8; 32], oos_hal::bootcard::Timing), String> {
    let (img, sha) = cardmode::running_image(&mut try_open_card(a, false)?, st, running)?;
    let (kernel, ramdisk, dt) = kexec::parts(&img)?;
    let old = update::fdt::tree_of(dt)?;
    let run = std::fs::read(kexec::RUNNING_TREE).map_err(|e| format!("{}: {}", kexec::RUNNING_TREE, e))?;
    let (tree, _) = update::fdt::with_loader_changes(old, old, &run)?;
    let (tree, max) = cardmode::trial_tree(&tree, oos_hal::target::ACTIVE.card_controller)?;
    kexec::load_with_tree(kernel, ramdisk, &tree, &cardmode::trial_cmdline(cmd))?;
    Ok((sha, max))
}

#[cfg(not(target_os = "linux"))]
fn card(_: &Args) {
    die("card runs on the unit only");
}

fn default_key() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".config/oos/update-signing.key")
}

fn load_seed(path: &Path) -> [u8; 32] {
    let t = std::fs::read_to_string(path)
        .unwrap_or_else(|e| die(&format!("{}: {} (oos-update keygen)", path.display(), e)));
    t.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .find(|l| !l.is_empty())
        .and_then(update::hash::unhex)
        .and_then(|b| b.try_into().ok())
        .unwrap_or_else(|| die(&format!("{}: no 64-digit hex secret key", path.display())))
}

fn keygen(a: &Args) {
    let out = a.val("--out").map(PathBuf::from).unwrap_or_else(default_key);
    if out.exists() {
        die(&format!(
            "{} exists: not overwritten (a lost key means every unit needs a hand-installed image)",
            out.display()
        ));
    }
    let mut seed = [0u8; 32];
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut seed))
            .unwrap_or_else(|e| die(&e.to_string()));
    }
    let pk = oos_hal::update::ed25519::public_key(&seed);
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d).unwrap_or_else(|e| die(&e.to_string()));
    }
    let text = format!(
        "# OOS update signing key (Ed25519 secret seed). Keep it secret and backed up; never put it in the repository.\n# public key {} (id {})\n{}\n",
        hex(&pk),
        hex(&pkg::key_id(&pk)),
        hex(&seed)
    );
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut f = options.open(&out).unwrap_or_else(|e| die(&format!("{}: {}", out.display(), e)));
        f.write_all(text.as_bytes()).unwrap_or_else(|e| die(&e.to_string()));
    }
    out!("secret key: {} (mode 0600)", out.display());
    out!("add this line to oos/keys/update.pub:");
    out!("{}  # id {}", hex(&pk), hex(&pkg::key_id(&pk)));
}

fn pack(a: &Args) {
    let img = read_file(a.val("--image").unwrap_or_else(|| die("pack --image IMG --build ID --out FILE")));
    let build = a.val("--build").unwrap_or_else(|| die("pack needs --build ID (the image's /etc/oos-build)"));
    let out = a.val("--out").unwrap_or_else(|| die("pack needs --out FILE"));
    let kernel = a
        .val("--kernel")
        .map(str::to_string)
        .unwrap_or_else(|| build.split(" kernel ").nth(1).unwrap_or("?").to_string());
    let info = card::check_image(&img).unwrap_or_else(|e| die(&format!("image: {}", e)));
    if info.len != img.len() {
        die(&format!("image is {} bytes, its sections end at {}", img.len(), info.len));
    }
    let backend = backend_arg(a);
    backend.check_startable(&img).unwrap_or_else(|e| die(&format!("image: {} (--backend {})", e, backend.name())));
    let seed = load_seed(&a.val("--key").map(PathBuf::from).unwrap_or_else(default_key));
    let pk = oos_hal::update::ed25519::public_key(&seed);
    if !update::trusted_keys().contains(&pk) {
        err!(
            "oos-update: WARNING: key {} is not in oos/keys/update.pub: units will refuse this package",
            hex(&pkg::key_id(&pk))
        );
    }
    // this tree's oos-update finishes a kexec start (update::kexec): the image says so in its package
    let key_text = hex(&pk);
    let mut extra = vec![kexec::LINE];
    if kexec::staged::image_keys(&img).contains(&pk) {
        extra.extend([kexec::staged::LINE, (kexec::staged::KEY, key_text.as_str())]);
    }
    let p = match (a.val("--release"), a.val("--attestation"), a.val("--release-key")) {
        (None, None, None) => pkg::build_for(&seed, backend, build, &kernel, &img, &extra),
        (Some(tag), Some(att), Some(key)) => {
            let attestation = update::hash::unhex(att)
                .and_then(|b| b.try_into().ok())
                .unwrap_or_else(|| die("--attestation needs the 64 hex digits of the bundle's SHA-256"));
            let rel = pkg::Release { seed: load_seed(Path::new(key)), tag, attestation };
            let rk = oos_hal::update::ed25519::public_key(&rel.seed);
            if !update::release_keys().contains(&rk) {
                err!("oos-update: WARNING: release key {} is not in oos/keys/release.pub", hex(&pkg::key_id(&rk)));
            }
            pkg::build_release_for(&seed, backend, &rel, build, &kernel, &img, &extra)
        }
        _ => die("pack: --release, --attestation and --release-key go together"),
    }
    .unwrap_or_else(|e| die(&e));
    pkg::verify(&p, &[pk], backend).unwrap_or_else(|e| die(&format!("self-check: {}", e)));
    std::fs::write(out, &p).unwrap_or_else(|e| die(&format!("{}: {}", out, e)));
    out!(
        "{}: build {}, {} bytes, key {}, target {}",
        out,
        build,
        p.len(),
        hex(&pkg::key_id(&pk)),
        pkg::target(backend)
    );
}

#[cfg(test)]
mod compatibility_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn preflight_refuses_oversized_staging_before_loading_but_warns_for_a_whole_package() {
        let ceiling = kexec::budget::MAX_PAYLOAD;
        assert_eq!(preflight_load(1, ceiling - 1, true, || Ok(())), Ok(None));
        assert!(preflight_load(1, ceiling, true, || panic!("oversized staged handoff reached loader")).is_err());
        assert!(preflight_load(usize::MAX, 1, false, || panic!("overflow reached loader")).is_err());
        let mut loaded = false;
        let warning = preflight_load(1, ceiling, false, || {
            loaded = true;
            Ok(())
        })
        .unwrap();
        assert!(loaded && warning.is_some_and(|w| w.starts_with("warning:")));
        assert_eq!(preflight_load(1, 1, true, || Err("load failed".into())), Err("load failed".into()));
    }

    #[test]
    fn status_identifies_staged_candidates_without_claiming_a_hash_check_in_quick_mode() {
        use card::Region::{Recovery, Slot};
        let candidate = update::Entry { build: "candidate".into(), sha256: [1; 32], len: 100, release: None };
        let installed = update::Entry { build: "installed".into(), sha256: [2; 32], len: 200, release: None };
        let st = State { staged: Some(candidate), current: Some(installed.clone()), ..State::default() };
        assert_eq!(image_identity(&st, Slot, 100, Some([1; 32])), "staged candidate build candidate");
        assert_eq!(image_identity(&st, Slot, 100, None), "same size as staged candidate build candidate");
        assert_eq!(image_identity(&st, Slot, 100, Some([3; 32])), "untracked");
        assert_eq!(image_identity(&st, Slot, 101, None), "untracked");
        assert_eq!(image_identity(&st, Recovery, 100, Some([1; 32])), "untracked");
        assert_eq!(image_identity(&st, Recovery, 200, Some([2; 32])), "build installed");
        assert_eq!(image_identity(&st, Recovery, 200, None), "same size as build installed");
        let st = State { previous: Some(installed), ..State::default() };
        assert_eq!(image_identity(&st, Slot, 200, Some([2; 32])), "build installed");
        // a dropped trial whose recovery a stick install set back to the rollback image: untracked until a start or a
        // rollback takes it as installed
        assert_eq!(image_identity(&st, Recovery, 200, Some([2; 32])), "untracked");
        assert_eq!(image_identity(&st, Recovery, 200, None), "untracked");
    }

    // The loop waiting before a slower restart (no oos-ui) is stopped and gone before stop_ui returns, so the loop
    // that a failed kexec start launches again is the only one
    #[test]
    fn a_loop_waiting_before_a_restart_is_stopped_before_the_marker_goes() {
        use std::cell::RefCell;
        const LOOP: u32 = 10;
        const UI: u32 = 11;
        for running in [vec![LOOP], vec![LOOP, UI], vec![UI]] {
            let table = RefCell::new(running.clone());
            let sent = RefCell::new(Vec::new());
            let done = stop_all(
                || table.borrow().clone(),
                |pid, sig| {
                    sent.borrow_mut().push((pid, sig));
                    // oos-ui ends on TERM; a loop that runs oos-ui ends after it, one that waits ends at once
                    let mut t = table.borrow_mut();
                    if pid == UI || !t.contains(&UI) {
                        t.retain(|&p| p != pid);
                    }
                },
                || {},
            );
            assert!(done && table.borrow().is_empty(), "{:?}", running);
            assert!(sent.borrow().iter().all(|&(_, sig)| sig == libc::SIGTERM));
            assert!(running.iter().all(|p| sent.borrow().iter().any(|&(q, _)| q == *p)));
        }
        // one that ignores TERM gets KILL after 30 rounds; one that survives that is reported
        let sent = RefCell::new(Vec::new());
        assert!(!stop_all(|| vec![LOOP], |pid, sig| sent.borrow_mut().push((pid, sig)), || {}));
        let sent = sent.into_inner();
        assert_eq!((sent.len(), sent[29].1, sent[30].1), (50, libc::SIGTERM, libc::SIGKILL));
    }

    #[test]
    fn legacy_board_scripts_choose_direct_install_without_quiescing() {
        let dir = std::env::temp_dir().join(format!("oos-quiesce-capability-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let board = dir.join("board");
        let touched = dir.join("quiesced");
        for supported in [false, true] {
            let script = format!(
                "#!/bin/sh\ncase \"$1\" in\nhas-kexec-quiesce) exit {};;\nkexec-quiesce) touch '{}' ; exit 0;;\n*) exit 2;;\nesac\n",
                if supported { 0 } else { 2 }, touched.display()
            );
            std::fs::write(&board, script).unwrap();
            std::fs::set_permissions(&board, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(board_can_quiesce(&board), supported);
            assert!(!touched.exists(), "capability detection must not unload drivers");
        }
        assert!(!board_can_quiesce(&dir.join("missing")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[path = "oos-update/boot_tests.rs"]
#[cfg(test)]
mod boot_tests;
#[path = "oos-update/undo_tests.rs"]
#[cfg(test)]
mod undo_tests;

#[path = "oos-update/maskrom_tests.rs"]
#[cfg(test)]
mod maskrom_tests;
