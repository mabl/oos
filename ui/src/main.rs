// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! oos-ui: the OOS oscilloscope screen.
//!
//!   oos-ui                         on the scope: DRM/KMS display, touch, front panel, control FIFO
//!   oos-ui --offline               start in offline mode: analog off, no demo on CH1-CH4
//!   oos-ui --safe                  on the scope: start with the default setup, the card's copy set aside
//!   oos-ui --script FILE           anywhere: run a command script off-screen and write screenshots (tests)
//!   oos-ui --replay FRAME.bin --pre "<:WAV:PRE? string>"   show a captured raw frame (CH1) instead of the demo source
//!   oos-ui --hw                    on the MHO900 by hand only (oos-mho-live, docs/mho.md "First acquisition"): the
//!                                  board `oos-fpgad mho-start` set up from /oos/mho-snapshot.txt, measured live
//!   --store-dir DIR                storage directory for setups, CSV and PNG (default /tmp/oos; scripts: the script's dir)
//!   --model NAME                   act as this model (DHO802 .. DHO924S), instead of /rigol/data/vendor.bin
//!   --limits FILE                  experimental limits (default /oos/limits.conf, docs/models.md)

// SCPI, web remote, display and the live source only run on the scope (Linux); the host build is the test runner and
// leaves them unused. The guard against dead code is the scope build (tools/check.sh target): what only the tests use
// is #[cfg(test)] or carries an allow with its reason. An MHO900 build (docs/mho.md) never reaches the DHO's hardware
// path either: its live compression, deep reads and core placement.
#![cfg_attr(any(not(target_os = "linux"), oos_board = "mho"), allow(dead_code))]

mod board;
mod cmd;
mod compress;
mod deepmeas;
mod drawpipe;
#[cfg(target_os = "linux")]
mod drm;
mod fastdraw;
mod font;
mod framestats;
mod gfx;
mod gpu;
mod hid;
#[cfg(target_os = "linux")]
mod input;
mod layout;
mod measures;
mod pacing;
#[cfg(test)]
mod perfguard;
mod platform;
mod protocols;
mod retirement;
mod scanout;
mod scpi;
mod shots;
mod site;
#[cfg(test)]
mod soak;
mod sparse;
mod stages;
mod store;
mod trig;
mod ui;
mod vpu;
mod wave;

// the system services (ADR 0064): their paths in this crate stay `crate::sysconf` and the like
#[cfg(target_os = "linux")]
use oos_system::hostname;
// the transports (ADR 0064), generic over the program they carry: here always `scpi::Program`
use oos_remote::{announce, hislip, http, vxi11};
// the model and the settings table (ADR 0064): their paths in this crate stay `crate::model` and the like
use oos_model::{decode, logic, math, model, settings, words, zone};
use oos_system::{
    base64, bootcard, clock, clockfloor, ethlink, gadget, json, mdns, net, net6, netacl, placement, remote, report,
    shutdown, sntp, ssh, sysconf, system, usbtmc,
};

use gfx::Canvas;
use ui::Ui;
use wave::Source;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn source(args: &[String]) -> Source {
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--fpga-live") {
        use board::Board;
        let pre = arg(args, "--pre").unwrap_or_else(|| "1,2,4000,1,8e-10,0,0,1.3333e-4,-11250,32768".into());
        let p: Vec<f64> = pre.trim().split(',').map(|s| s.trim().parse().unwrap_or(0.0)).collect();
        if let Some(shared) = board::board().live(args) {
            return Source::Live { shared, seen: 0, words: Vec::new(), xinc: p[4], yinc: p[7], yorg: p[8], yref: p[9] };
        }
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--hw") {
        use board::Board;
        let mask =
            arg(args, "--app-mask").and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()).unwrap_or(1);
        let cal_dir = arg(args, "--cal").unwrap_or_else(|| "/rigol/data".into());
        eprintln!("oos-ui: board {}", board::board().name());
        let shared = board::board().spawn(board::Spawn {
            mask,
            program_afe: args.iter().any(|a| a == "--afe"),
            cal_dir,
            start_up: arg(args, "--start-up"),
        });
        return Source::Hw { shared, seen: 0 };
    }
    if let Some(path) = arg(args, "--replay") {
        let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {}", path, e));
        let words: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        // :WAV:PRE? = format,type,points,count,xinc,xorigin,xref,yinc,yorigin,yref
        let pre = arg(args, "--pre").unwrap_or_else(|| "1,2,4000,1,8e-10,0,0,1.3333e-4,-11250,32768".into());
        let p: Vec<f64> = pre.trim().split(',').map(|s| s.trim().parse().unwrap_or(0.0)).collect();
        return Source::Replay { words, xinc: p[4], yinc: p[7], yorg: p[8], yref: p[9] };
    }
    Source::Demo { t: 0.0 }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--fpga-dry") {
        // print the register writes of the live source (no hardware access)
        use board::Board;
        board::board().dry();
        return;
    }
    // the unit: model from /rigol/data/vendor.bin, standard limits plus /oos/limits.conf (docs/models.md);
    // before the source starts, the acquisition thread reads it
    let explicit = arg(&args, "--limits");
    let limits = explicit.clone().unwrap_or_else(|| oos_hal::model::LIMITS_CONF.into());
    let mut p = oos_hal::model::Platform::detect_sources(
        &arg(&args, "--cal").unwrap_or_else(|| oos_hal::model::CAL_DIR.into()),
        &limits,
        explicit.is_some(),
        arg(&args, "--model").as_deref(),
    );
    // an identity option given twice or as `--model=NAME`: no acquisition takes this platform (oos_hal::mho::identity)
    for k in ["--model", "--limits", "--cal"] {
        if let Err(e) = oos_hal::model::identity_option(&args, k) {
            p.faults.push(e);
        }
    }
    // the saved setup's selection for the own start (rcS, before oos-ui runs), on the inputs of this model
    #[cfg(all(target_os = "linux", oos_board = "mho"))]
    if args.get(1).is_some_and(|a| a == "--publish-mho-start-inputs") {
        oos_hal::model::init(p);
        if let Err(e) = ui::startup_store::selection::publish(std::path::Path::new(SETUP_FILE), || Ok(())) {
            eprintln!("oos-ui: could not publish the restored input selection: {e}");
            std::process::exit(1);
        }
        return;
    }
    eprintln!("oos-ui: {} ({})", p.ident(), p.caps_line());
    for u in &p.unit {
        eprintln!("oos-ui: unit default {} ({})", u, oos_hal::model::UNIT_CONF);
    }
    for o in &p.overrides {
        eprintln!("oos-ui: EXPERIMENTAL limit {}", o);
    }
    for w in &p.warnings {
        eprintln!("oos-ui: {}", w);
    }
    // the identity the own path binds its hand-over to (oos_hal::mho::identity), resolved before any setup is restored
    #[cfg(oos_board = "mho")]
    match oos_hal::mho::identity::resolve(&p, oos_hal::mho::identity::Purpose::Acquire) {
        Ok(a) => eprintln!("oos-ui: analog {}", a.line()),
        Err(e) => eprintln!("oos-ui: analog: no acquisition: {}", e),
    }
    let experimental = p.experimental();
    let foreign = p.foreign.clone();
    let drives = p.drives_hardware();
    oos_hal::model::init(p);
    // the floors of the live compression, read now so that a setting that is not a whole number is named at the
    // start (ADR 0114), not when a view first compresses
    let _ = board::policy::compress::floors();
    // another board (docs/porting.md), or a build for a board without acquisition code (the MHO900, docs/mho.md): no
    // hardware source, the demo signal instead; on a board that takes them by hand, `--hw` and `--fpga-live` stay
    let by_hand = foreign.is_none() && <board::Active as board::Board>::LIVE_BY_HAND;
    let args: Vec<String> = match drives {
        false => args
            .iter()
            .filter(|a| a.as_str() != "--afe" && (!matches!(a.as_str(), "--hw" | "--fpga-live") || by_hand))
            .cloned()
            .collect(),
        true => args,
    };
    // the boot card's lines of the kernel log, read once on a helper thread (System info, :SYSTem:CARD?); it moves
    // itself to the A53 first, also when a failed read is tried again from the frame loop or the SCPI thread
    bootcard::start();
    // on the unit the frame loop and the acquisition thread (started with the source) keep the two A72 for themselves
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--hw") {
        placement::pin_to_big_cores();
        placement::place(placement::Role::Ui);
    }
    // SIGTERM and SIGINT end every loop below in order, the acquisition released (`release_acquisition`): taken
    // before the source starts its thread
    #[cfg(target_os = "linux")]
    input::install_signal_handlers();
    let mut ui = Ui::new(source(&args));
    if args.iter().any(|a| a == "--offline") {
        ui.set_offline(true);
    }
    if let Some(m) = &foreign {
        ui.toast(&format!(
            "This is a {}: OOS drives DHO800/DHO900 hardware only. Demo signal shown (docs/porting.md)",
            m
        ));
    } else if !drives && !args.iter().any(|a| a == "--hw") {
        ui.toast(&format!(
            "OOS does not acquire on the {} yet: demo signal shown (docs/mho.md)",
            oos_hal::target::ACTIVE.family_name
        ));
    }
    ui.overclock.path = limits;
    if experimental {
        ui.toast("Experimental limits active (limits.conf), see System > System info");
    }
    if let Some(script) = arg(&args, "--script") {
        // host test runs store next to the script (build.sh: target/test-shots)
        if let Some(d) = std::path::Path::new(&script).parent().filter(|d| !d.as_os_str().is_empty()) {
            ui.files.dir = d.to_path_buf();
        }
        if let Some(d) = arg(&args, "--store-dir") {
            ui.files.dir = d.into();
        }
        // another screen than the panel (host only: the device shows the panel it has)
        if let Some(s) = arg(&args, "--size") {
            match ui::Screen::parse(&s) {
                Some(scr) => ui.scr = scr,
                None => {
                    eprintln!("oos-ui: --size {}: give WIDTHxHEIGHT, at least {}x{}", s, ui::PANEL_W, ui::PANEL_H);
                    exit_released(&ui, 2);
                }
            }
        }
        // `--gpu HELPER`: the picture through the GPU helper, read back every frame (host tests in a container)
        let gpu = arg(&args, "--gpu").map(|h| {
            let mut g = gpu::Gpu::start(&h).unwrap_or_else(|e| {
                eprintln!("oos-ui: --gpu: {}", e);
                exit_released(&ui, 2)
            });
            g.target_memory(0, ui.scr.w, ui.scr.h).unwrap_or_else(|e| {
                eprintln!("oos-ui: --gpu: {}", e);
                exit_released(&ui, 2)
            });
            g
        });
        run_script(&mut ui, &script, gpu);
        if !release_acquisition(&ui) {
            std::process::exit(1);
        }
        return;
    }
    if let Some(d) = arg(&args, "--store-dir") {
        ui.files.dir = d.into();
    }
    if args.iter().any(|a| a == "--serve") {
        return serve(ui, &args);
    }
    #[cfg(target_os = "linux")]
    {
        std::process::exit(device_main(ui, &args));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = ui;
        eprintln!("oos-ui: no display backend on this OS; use --script FILE");
    }
}

/// No display and no hardware: the demo source behind SCPI and the web server on a computer, which also accepts
/// HiSLIP. VXI-11 stays on the scope, where port 111 is free. `OOS_DEMO_LOOP=<mask>` puts the generator on those
/// channels, as a cable from the output would.
fn serve(mut ui: Ui, args: &[String]) {
    let (mut web, mut scpi, mut vxi, mut hislip, mut ann) = lan(false, args, &ui.acl(), true);
    ui.computer_listeners(vxi.service_port().is_some(), hislip.port());
    let mut cv = Canvas::new(ui.scr.w, ui.scr.h);
    let live = shots::Live::default();
    while !ui.asks.quit && !stop_signalled() {
        ui.step(0.04);
        ui.render(&mut cv);
        scpi.poll(&mut ui, &cv);
        vxi.poll_async(&mut |program| scpi.poll_program(&mut ui, &cv, program));
        hislip.poll_async(&mut |program| scpi.poll_program(&mut ui, &cv, program));
        for c in web.poll(&mut site::Ctx::new(&mut ui, &cv, &mut scpi).with_live(&live)) {
            cmd::run(&mut ui, &c);
        }
        ann.poll();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if !release_acquisition(&ui) {
        std::process::exit(1);
    }
}

/// SIGTERM or SIGINT came (`input::install_signal_handlers`): the loop ends in order.
fn stop_signalled() -> bool {
    #[cfg(target_os = "linux")]
    return input::stop_requested();
    #[cfg(not(target_os = "linux"))]
    false
}

/// The argument that names this run's acquisition thread as one released in order (`Board::retire`): the MHO900's own
/// path, chosen by it for the whole run (`board::mho::OWN_ARG`, as `Mho::spawn` reads it). None where the board's
/// thread needs no release: the DHO's; and without the argument the MHO900 snapshot's.
#[cfg(oos_board = "mho")]
const RELEASED_BY_ARG: Option<&str> = Some(board::mho::OWN_ARG);
#[cfg(not(oos_board = "mho"))]
const RELEASED_BY_ARG: Option<&str> = None;

/// Whether the run with `args` has an acquisition thread to release: `released_by` (`RELEASED_BY_ARG`) among them.
fn releases(released_by: Option<&str>, mut args: impl Iterator<Item = String>) -> bool {
    released_by.is_some_and(|own| args.any(|a| a == own))
}

/// The acquisition thread's orderly end (`Board::retire`: asked, acknowledged, joined), started on a worker of its own
/// with a clone of the source's shared state, so that no exit path waits for the join past its deadline
/// (`retirement`). None where nothing needs a release (`releases`); no lock of the shared state is taken here.
fn retire_acquisition(ui: &Ui) -> Option<retirement::Retirement> {
    #[cfg(target_os = "linux")]
    if let Source::Hw { shared, .. } = &ui.src {
        if !releases(RELEASED_BY_ARG, std::env::args()) {
            return None;
        }
        use board::Board;
        let shared = shared.clone();
        return Some(retirement::Retirement::start(move || board::board().retire(&shared)));
    }
    let _ = ui;
    None
}

/// The acquisition released before oos-ui exits other than through the device's close, waited for at most
/// `retirement::WAIT`: what it left, or why its release is not confirmed. Whether it was released in order, or needed
/// no release.
fn release_acquisition(ui: &Ui) -> bool {
    retire_acquisition(ui).is_none_or(|r| r.wait(std::time::Instant::now() + retirement::WAIT).log())
}

/// `release_acquisition`, then the exit with `code`, never 0 when the release is not confirmed.
fn exit_released(ui: &Ui, code: i32) -> ! {
    let released = release_acquisition(ui);
    std::process::exit(retirement::exit_status(code, released))
}

/// The scope, where port 111 is free for VXI-11: the acquisition device is present, or the boot identity was read.
/// A computer has neither, and accepts HiSLIP instead; the scope accepts it too with its switch (`hislip_listens`).
fn on_scope() -> bool {
    std::path::Path::new("/dev/xdma0_bypass").exists()
        || matches!(oos_hal::model::platform().source, oos_hal::model::Source::Vendor)
}

/// oos-ui's version, which the identification page and the announcement name: oos-remote's own is not released.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// SCPI, the web server, and whichever of VXI-11 and HiSLIP this machine accepts, plus the announcement. `acl`: the
/// address list they check, the one the screen sets (`Ui::acl`); `hislip`: `remote.hislip` (`hislip_listens`).
fn lan(
    scope: bool,
    args: &[String],
    acl: &netacl::Shared,
    hislip: bool,
) -> (site::Web, scpi::Scpi, vxi11::Server<scpi::Program>, hislip::Server<scpi::Program>, announce::Announcer) {
    let (web, scpi, vxi, hislip) = lan_servers(scope, args, acl, hislip);
    let services = announce::listening(web.port(), scpi.port(), vxi.service_port(), hislip.port());
    let ann = announce::Announcer::open(&services, VERSION);
    (web, scpi, vxi, hislip, ann)
}

/// The listeners of `lan` without the announcement: the scope announces itself by name (mdns.rs, System > Network).
fn lan_servers(
    scope: bool,
    args: &[String],
    acl: &netacl::Shared,
    hislip_on: bool,
) -> (site::Web, scpi::Scpi, vxi11::Server<scpi::Program>, hislip::Server<scpi::Program>) {
    let mut web = site::Web::open(lan_port(args, "--web-port", 8080));
    let mut scpi = scpi::Scpi::open(lan_port(args, "--scpi-port", 5555));
    let mut vxi = if scope { vxi11::Server::open() } else { vxi11::Server::closed() };
    let hislip_port = lan_port(args, "--hislip-port", hislip::PORT);
    let mut hislip = hislip::Server::closed();
    hislip.set_open(hislip_listens(scope, hislip_on).then_some(hislip_port));
    (web.acl, scpi.acl, vxi.acl, hislip.acl) = (acl.clone(), acl.clone(), acl.clone(), acl.clone());
    web.offer(http::Offer {
        scpi_port: scpi.port(),
        vxi11: vxi.service_port().is_some(),
        hislip_port: hislip.port(),
        version: VERSION,
    });
    (web, scpi, vxi, hislip)
}

/// Whether HiSLIP listens: on a computer always (it has no VXI-11), on the scope only with `remote.hislip`, which is
/// off by default until HiSLIP ran on a unit (ADR 0102).
fn hislip_listens(scope: bool, switch: bool) -> bool {
    !scope || switch
}

/// HiSLIP's port tried again (`remote_services`, once a second) while it should listen and is not up: true when it
/// came up, so the identification page and discovery are offered it.
fn hislip_again(h: &mut hislip::Server<scpi::Program>, scope: bool, switch: bool, port: u16) -> bool {
    hislip_listens(scope, switch) && h.listen_again(port)
}

fn lan_port(args: &[String], name: &str, d: u16) -> u16 {
    arg(args, name).and_then(|p| p.parse().ok()).unwrap_or(d)
}

/// The name responder's services as System > Network sets them, made to match the listeners that are really up:
/// VXI-11 only where it listens, HiSLIP where it does, and LXI discovery (`_lxi._tcp`) beside the web server, both
/// pointing at the identification page.
fn mdns_services(mut c: mdns::Config, web: Option<u16>, vxi: Option<u16>, hislip: Option<u16>) -> mdns::Config {
    if vxi.is_none() {
        c.services.retain(|s| s.kind != "_vxi-11._tcp");
    }
    if let Some(p) = web.filter(|_| c.services.iter().any(|s| s.kind == "_http._tcp")) {
        let path = format!("path={}", announce::IDENTIFICATION_PATH);
        c.services.push(mdns::Service { kind: "_lxi._tcp".into(), port: p, txt: vec![path] });
    }
    if let Some(p) = hislip {
        c.services.push(mdns::Service { kind: "_hislip._tcp".into(), port: p, txt: Vec::new() });
    }
    c
}

/// The layers of a GPU picture (System > Graphics = GPU): under and over the traces, and the traces as jobs. The
/// picture itself is in the display's buffer; it comes back into the caller's canvas only when asked.
struct GpuLayers {
    under: Canvas,
    over: Canvas,
    jobs: Vec<ui::TraceJob>,
}

impl GpuLayers {
    /// The layers record commands that the GPU draws (`gfx::Canvas::record`); `OOS_GPU_PIXELS=1`: they are drawn
    /// on the CPU and uploaded as pixels, as before (for comparison).
    fn new(w: i32, h: i32) -> GpuLayers {
        let (mut under, mut over) = (Canvas::new(w, h), Canvas::new_layer(w, h));
        let rec = std::env::var_os("OOS_GPU_PIXELS").is_none();
        under.record(rec);
        over.record(rec);
        GpuLayers { under, over, jobs: Vec::new() }
    }

    /// The screen in layers at `w` x `h`: the panel's, or (`view`) the monitor's own layout.
    fn draw(&mut self, ui: &mut Ui, w: i32, h: i32, view: bool) {
        if (self.under.w, self.under.h) != (w, h) {
            *self = GpuLayers::new(w, h);
        }
        let mut l = ui::Layers { under: &mut self.under, over: Some(&mut self.over), jobs: Vec::new() };
        if view {
            ui.render_view_layers(&mut l);
        } else {
            ui.render_layers(&mut l);
        }
        self.jobs = std::mem::take(&mut l.jobs);
    }

    fn quad<'a>(&'a self, ui: &'a Ui, src: gfx::Rect, dst: gfx::Rect, filter: bool, reuse: bool) -> gpu::Quad<'a> {
        gpu::Quad {
            under: Some(&self.under),
            over: Some(&self.over),
            size: (self.under.w, self.under.h),
            src,
            dst,
            filter,
            reuse,
            jobs: &self.jobs,
            ph: &ui.ph,
            phz: &ui.phz,
        }
    }

    /// The panel's picture into `target` (the size of `cv`); with `read` it also comes back into `cv` (the web page,
    /// screenshots, SCPI).
    fn compose(
        &mut self,
        ui: &mut Ui,
        g: &mut gpu::Gpu,
        cv: &mut Canvas,
        target: usize,
        read: bool,
    ) -> Result<(), String> {
        self.draw(ui, cv.w, cv.h, false);
        let full = gfx::Rect::new(0, 0, cv.w, cv.h);
        g.compose(target, None, &[self.quad(ui, full, full, false, false)], read.then_some(cv))
    }
}

/// The monitor's picture on the GPU (Display > HDMI with Graphics = GPU), right after the panel's: Mirror and
/// Waveform take the panel's layers again without a new upload (quad 0); Layout draws the monitor's own layers. The
/// monitor is `mw` x `mh`; the picture goes to `target`, read back with `read` (as `Gpu::submit`).
fn hdmi_gpu_frame(
    ui: &mut Ui,
    g: &mut gpu::Gpu,
    panel: &GpuLayers,
    view: &mut GpuLayers,
    head: &mut Option<Canvas>,
    (mw, mh): (i32, i32),
    (target, read): (usize, bool),
) -> Result<gpu::Ticket, String> {
    let whole = gfx::Rect::new(0, 0, ui.scr.w, ui.scr.h);
    let fit_of = |sw: i32, sh: i32, dw: i32, dh: i32| {
        let f = gfx::Fit::new(sw, sh, dw, dh);
        let (w, h) = f.size();
        gfx::Rect::new(f.x0 as i32, f.y0 as i32, w as i32, h as i32)
    };
    let mirror = |g: &mut gpu::Gpu| {
        g.submit(target, Some(0), &[panel.quad(ui, whole, fit_of(whole.w, whole.h, mw, mh), true, true)], read)
    };
    match ui.m.hdmi {
        model::HdmiMode::Layout => match ui::Screen::for_monitor(mw, mh) {
            Some(s) => {
                view.draw(ui, s.w, s.h, true);
                // quad 0 stays the panel's: an empty one, the monitor's layers go to quad 1
                let none = gpu::Quad {
                    under: None,
                    over: None,
                    size: (1, 1),
                    src: gfx::Rect::new(0, 0, 1, 1),
                    dst: gfx::Rect::new(0, 0, 0, 0),
                    filter: false,
                    reuse: false,
                    jobs: &[],
                    ph: &ui.ph,
                    phz: &ui.phz,
                };
                let q = view.quad(ui, gfx::Rect::new(0, 0, s.w, s.h), gfx::Rect::new(0, 0, mw, mh), true, false);
                g.submit(target, None, &[none, q], read)
            }
            None => mirror(g),
        },
        model::HdmiMode::Waveform => {
            // as `hdmi_workspace`: the settings line in a band on top, the waveform area as large as it fits under it
            let body = ui.frame().body;
            let (sw, sh) = (ui.scr.w, body.h);
            let band = 48.max((mh - mw * sh / sw) / 2);
            let r = fit_of(sw, sh, mw, mh - band);
            let hc = head.get_or_insert_with(|| Canvas::new(mw, band));
            if (hc.w, hc.h) != (mw, band) {
                *hc = Canvas::new(mw, band);
            }
            hc.clear(HDMI_BG);
            let f = font::Fonts::get(0);
            hc.text_in(&f.xl, gfx::Rect::new(0, 0, mw, band), 1, &ui.hdmi_header(), gfx::rgb(0xe6, 0xed, 0xf3));
            // the waveform area without the bars and menus: the layer over the traces as it was before them
            let over =
                ui.hdmi.over.as_ref().filter(|o| (o.w, o.h) == (panel.under.w, panel.under.h)).unwrap_or(&panel.over);
            let plot = gpu::Quad {
                over: Some(over),
                reuse: false,
                ..panel.quad(ui, body, gfx::Rect::new(r.x, band, r.w, r.h), true, false)
            };
            let line = gpu::Quad {
                under: Some(hc),
                over: None,
                size: (mw, band),
                src: gfx::Rect::new(0, 0, mw, band),
                dst: gfx::Rect::new(0, 0, mw, band),
                filter: false,
                reuse: false,
                jobs: &[],
                ph: &ui.ph,
                phz: &ui.phz,
            };
            g.submit(target, Some(HDMI_BG), &[plot, line], read)
        }
        model::HdmiMode::Mirror => mirror(g),
    }
}

/// Background of the HDMI workspace.
const HDMI_BG: u32 = 0x0d1117;

/// The GPU helper started; it answers later (`Device::gpu_follow`).
#[cfg(target_os = "linux")]
fn start_gpu() -> Result<gpu::Starting, String> {
    placement::pin_to_big_cores();
    placement::place(placement::Role::Ui);
    gpu::Gpu::spawn(std::process::Command::new(gpu::HELPER), std::time::Instant::now())
}

/// The started helper with the panel's scan-out buffers as targets 0 to 2 (the monitor's follow them, up to the
/// helper's 8).
#[cfg(target_os = "linux")]
fn gpu_targets(mut g: gpu::Gpu, disp: &drm::Display) -> Result<gpu::Gpu, String> {
    for i in 0..disp.buffers() {
        let (fd, pitch) = disp.export(i).map_err(|e| format!("export: {}", e))?;
        g.target_dmabuf(i, disp.width, disp.height, pitch, fd)?;
    }
    g.monitor_targets_from(disp.buffers());
    Ok(g)
}

fn run_script(ui: &mut Ui, path: &str, mut gpu: Option<gpu::Gpu>) {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("oos-ui: --script {}: {}", path, e);
        exit_released(ui, 2)
    });
    let mut cv = Canvas::new(ui.scr.w, ui.scr.h);
    let mut gl = GpuLayers::new(ui.scr.w, ui.scr.h);
    // with --gpu, `OOS_GPU_HDMI=1920x1080 OOS_GPU_HDMI_MODE=Mirror|Waveform|Layout`: each shot also writes the
    // monitor's picture as the GPU puts it together (`<shot>-hdmi.ppm`)
    let hdmi = std::env::var("OOS_GPU_HDMI").ok().and_then(|s| ui::Screen::parse(&s)).filter(|_| gpu.is_some());
    if let Some(m) = std::env::var("OOS_GPU_HDMI_MODE")
        .ok()
        .and_then(|v| model::HDMI_MODES.iter().copied().find(|x| format!("{:?}", x) == v))
    {
        ui.m.hdmi = m;
    }
    let (mut gl_view, mut gl_head, mut hdmi_cv) = (GpuLayers::new(1, 1), None, hdmi.map(|s| Canvas::new(s.w, s.h)));
    if let (Some(g), Some(s)) = (gpu.as_mut(), hdmi) {
        if let Err(e) = g.target_memory(2, s.w, s.h) {
            eprintln!("oos-ui: GPU HDMI target: {}", e);
            exit_released(ui, 3);
        }
    }
    ui.info = "host test run".into();
    let mut shot_n = 0;
    // for the script command `scpi`: the interpreter without a port
    let mut scpi = scpi::Scpi::open(0);
    // one frame: on the CPU, or in layers through the GPU and read back
    fn frame(ui: &mut Ui, cv: &mut Canvas, gpu: &mut Option<gpu::Gpu>, gl: &mut GpuLayers, shot_n: &mut u32) {
        ui.step(1.0 / 30.0);
        ui.hdmi.snap_want = std::env::var_os("OOS_GPU_HDMI").is_some();
        match gpu.as_mut() {
            Some(g) => {
                if let Err(e) = gl.compose(ui, g, cv, 0, true) {
                    eprintln!("oos-ui: GPU frame: {}", e);
                    exit_released(ui, 3);
                }
            }
            None => ui.render(cv),
        }
        if let Some(p) = ui.asks.shot.take() {
            save_shot(ui, cv, p, shot_n);
        }
        if let Some(p) = ui.asks.report.take() {
            save_report(ui, cv, &p);
        }
    }
    frame(ui, &mut cv, &mut gpu, &mut gl, &mut shot_n);
    // SIGTERM or SIGINT ends the script before its next command or frame; the caller releases the acquisition
    'script: for line in text.lines() {
        if ui.asks.quit || stop_signalled() {
            break;
        }
        match cmd::run(ui, line) {
            cmd::Out::Frames(n) => {
                for _ in 0..n {
                    if stop_signalled() {
                        break 'script;
                    }
                    frame(ui, &mut cv, &mut gpu, &mut gl, &mut shot_n);
                }
            }
            cmd::Out::Shot(p) => {
                frame(ui, &mut cv, &mut gpu, &mut gl, &mut shot_n);
                if let Err(e) = cmd::write_ppm(&cv, &p) {
                    eprintln!("oos-ui: shot {}: {}", p, e);
                    exit_released(ui, 3);
                }
                println!("shot {}", p);
                if let (Some(g), Some(hc)) = (gpu.as_mut(), hdmi_cv.as_mut()) {
                    let (w, h) = (hc.w, hc.h);
                    if let Err(e) = hdmi_gpu_frame(ui, g, &gl, &mut gl_view, &mut gl_head, (w, h), (2, true))
                        .and_then(|t| g.collect(t, Some(hc)))
                    {
                        eprintln!("oos-ui: GPU HDMI: {}", e);
                        exit_released(ui, 3);
                    }
                    let hdmi_shot = p.replace(".ppm", "-hdmi.ppm");
                    if let Err(e) = cmd::write_ppm(hc, &hdmi_shot) {
                        eprintln!("oos-ui: shot {}: {}", hdmi_shot, e);
                        exit_released(ui, 3);
                    }
                    // OOS_GPU_TIMES=<file>: the helper's time of the last panel frame and of this monitor frame, a
                    // line per shot (gpu/test-host.sh: the monitor's cost per pixel against the panel's)
                    if let Some(f) = std::env::var_os("OOS_GPU_TIMES") {
                        use std::io::Write;
                        let line = format!("{:.3} {:.3}\n", g.times.panel, g.times.monitor);
                        let _ = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(f)
                            .and_then(|mut f| f.write_all(line.as_bytes()));
                    }
                }
            }
            cmd::Out::Scpi(path, message) => {
                // an answer that waits for an operation (`*OPC?` after `:SINGle`) gets frames until it is there; the
                // bound is a number of frames, not a time
                let mut program = scpi::Program::new(&message);
                let mut answer = scpi.poll_program(ui, &cv, &mut program);
                for _ in 0..600 {
                    if answer.is_some() {
                        break;
                    }
                    if stop_signalled() {
                        break 'script;
                    }
                    frame(ui, &mut cv, &mut gpu, &mut gl, &mut shot_n);
                    answer = scpi.poll_program(ui, &cv, &mut program);
                }
                use std::io::Write;
                // the message, then its answer on lines of its own; an empty answer is an empty line
                let answer = answer.unwrap_or_else(|| b"(no answer after 600 frames)".to_vec());
                let mut out = format!("> {}\n", message).into_bytes();
                out.extend_from_slice(&answer);
                if answer.last() != Some(&b'\n') {
                    out.push(b'\n');
                }
                let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
                if let Err(e) = file.and_then(|mut f| f.write_all(&out)) {
                    eprintln!("oos-ui: scpi answers {}: {}", path, e);
                    exit_released(ui, 3);
                }
            }
            cmd::Out::None => {}
        }
    }
}

/// Writes a requested screenshot of the frame just rendered: "" = /tmp/oos-shot-N.ppm, *.png = PNG (storage, the
/// toast shows the file name), else PPM.
fn save_shot(ui: &mut Ui, cv: &Canvas, p: String, n: &mut u32) {
    let path = if p.is_empty() {
        *n += 1;
        format!("/tmp/oos-shot-{}.ppm", n)
    } else {
        p
    };
    let png = path.ends_with(".png");
    let r = if png { store::write(std::path::Path::new(&path), &store::png_of(cv)) } else { cmd::write_ppm(cv, &path) };
    match r {
        Ok(()) if png => {
            ui.flush_stick();
            ui.toast(&format!("Saved {}{}", store::file_name(std::path::Path::new(&path)), ui.saved_where()));
        }
        Ok(()) => ui.toast(&format!("Saved {}", path)),
        Err(e) => ui.toast(&format!("Screenshot failed: {}", e)),
    }
}

/// The problem report of the picture just made (ADR 0120, docs/report.md): for Report a problem (an empty `path`) to
/// its page, else, as the control FIFO's `report <path>` asks, the tar into `path`, its size and checksum into the log.
fn save_report(ui: &mut Ui, cv: &Canvas, path: &str) {
    let r = cmd::report::gather(ui, Some(store::png_of(cv)), std::path::Path::new("/"));
    if path.is_empty() {
        return ui.report_made(r);
    }
    let p = std::path::Path::new(path);
    let stem = p.file_stem().map_or("oos-report".into(), |s| s.to_string_lossy().into_owned());
    let b = r.bundle(&stem);
    match store::write_durable(p, &b.bytes) {
        Ok(()) => eprintln!("oos-ui: report {}: {} bytes, sha256 {}", path, b.bytes.len(), b.sha256),
        Err(e) => eprintln!("oos-ui: report {} not saved: {}", path, e),
    }
}

/// Settings of the running oos-ui (key = value text, store.rs), kept in RAM for restarts within one boot.
#[cfg(target_os = "linux")]
const SETUP_FILE: &str = "/tmp/oos-ui.setup";
/// Power-on pictures, first found wins: a picture copied by rcS from removable media, then the image's own.
const SPLASH: [&str; 2] = ["/tmp/oos-splash.ppm", "/etc/oos/splash.ppm"];

/// Power off / restart through the front-panel MCU, as the stock system does (board.md 4/8.3): LEDs off, the card
/// brought to a clean state first (`oos-data-close close`: the USB stick unmounted, everything synced, /oos read only;
/// a plain sync when that fails), then `FA 05 01` twice (power off) or `FA 05 03` (restart). Whether the MCU waits for
/// Linux to halt is not known; an update job keeps the card busy and refuses the power-off (`Ui::update_busy`). When
/// the power has not gone after `POWER_WAIT_MS`, /oos is made writable again (`reopen`).
#[cfg(target_os = "linux")]
fn power(inp: &mut input::Inputs, a: ui::PowerAction) -> bool {
    use board::Board;
    eprintln!("oos-ui: power {:?}", a);
    inp.set_leds(0);
    let closed = oos_hal::fsutil::data_close("close");
    match &closed {
        Ok(l) => eprintln!("oos-ui: {}", l),
        Err(e) => {
            eprintln!("oos-ui: {}; synced only", e);
            store::sync_disks();
        }
    }
    match a {
        ui::PowerAction::Off => {
            inp.send(&board::board().panel_cmd(board::PanelCmd::PowerOff));
            inp.send(&board::board().panel_cmd(board::PanelCmd::PowerOff));
        }
        ui::PowerAction::Restart => inp.send(&board::board().panel_cmd(board::PanelCmd::Restart)),
    }
    std::thread::sleep(std::time::Duration::from_millis(POWER_WAIT_MS));
    resume_setup_storage(closed.is_ok(), sysconf::data_partition(), || oos_hal::fsutil::data_close("reopen"))
}

/// Resume writes when storage stayed writable, is RAM only, or has been reopened after a failed power action.
#[cfg(any(target_os = "linux", test))]
fn resume_setup_storage(closed: bool, has_data: bool, reopen: impl FnOnce() -> Result<String, String>) -> bool {
    if !closed || !has_data {
        eprintln!("oos-ui: power did not go; setup storage stayed writable");
        return true;
    }
    match reopen() {
        Ok(line) => {
            eprintln!("oos-ui: power did not go; {}", line);
            true
        }
        Err(error) => {
            eprintln!("oos-ui: power did not go; {}", error);
            false
        }
    }
}

/// How long `power` waits for the MCU to cut the power before it gives the card back.
#[cfg(target_os = "linux")]
const POWER_WAIT_MS: u64 = 3000;

/// The spectrum thread is opt-in until it has been verified on hardware (ADR 0010).
#[cfg(any(target_os = "linux", test))]
const ANALYSIS_BACKGROUND: sysconf::Flag = sysconf::Flag { key: "analysis.background", env: None, on: "on" };

#[cfg(target_os = "linux")]
fn device_main(mut ui: Ui, args: &[String]) -> i32 {
    use board::Board;
    ui.measure_in_background();
    if ANALYSIS_BACKGROUND.get() {
        ui.analysis_in_background();
    }
    let mut disp = open_display(&mut ui);
    let mut inp = input::Inputs::open(args);
    // "app UI loaded", sent once at the end of the start-up (board.md section 4)
    inp.send(&board::board().panel_cmd(board::PanelCmd::UiLoaded));
    // start-up screen (ui/startup.rs) while the acquisition hardware starts; the own picture is its background
    let start_up = arg(args, "--start-up");
    power_on_picture(&mut ui, &mut disp, start_up.as_deref());
    restore_settings(&mut ui, args.iter().any(|a| a == "--safe"));
    let mut d = Device::new(ui, disp, inp, start_up, args);
    while !d.ui.asks.quit && !input::stop_requested() {
        d.pass();
    }
    let code = d.exit_code;
    let released = d.close();
    retirement::exit_status(code, released)
}

/// The panel: the first DRM card node that drives a display (the GPU's card node has no display and is skipped,
/// and which of the two the kernel numbers first depends on the order the drivers probe in); the layout follows its
/// size. Without one oos-ui ends.
#[cfg(target_os = "linux")]
fn open_display(ui: &mut Ui) -> drm::Display {
    let mut errors = Vec::new();
    let mut found = None;
    for n in 0..8 {
        let path = format!("/dev/dri/card{}", n);
        if !std::path::Path::new(&path).exists() {
            continue;
        }
        match drm::Display::open(&path) {
            Ok(d) => {
                eprintln!("oos-ui: display on {}", path);
                found = Some(d);
                break;
            }
            Err(e) => errors.push(format!("{}: {}", path, e)),
        }
    }
    let Some(disp) = found else {
        eprintln!("oos-ui: display: no DRM card drives a display ({})", errors.join("; "));
        exit_released(ui, 1);
    };
    eprintln!("oos-ui: display {}x{}", disp.width, disp.height);
    // the layout follows the panel of the unit (the DHO800/DHO900: 1024 x 600); a smaller one keeps the panel layout
    if let Some(s) = ui::Screen::of_size(disp.width, disp.height) {
        ui.scr = s;
    }
    disp
}

/// The own picture: the background of the start-up screen (`--start-up`), else for 2 s at the first start of a boot.
#[cfg(target_os = "linux")]
fn power_on_picture(ui: &mut Ui, disp: &mut drm::Display, start_up: Option<&str>) {
    if start_up.is_some() {
        let mut cv = Canvas::new(ui::PANEL_W, ui::PANEL_H);
        let splash =
            SPLASH.iter().find_map(|p| std::fs::read(p).ok()).and_then(|b| store::ppm_into(&b, &mut cv)).map(|_| cv.px);
        ui.start_up_begin(splash);
    }
    // own picture at power-on: without the start-up screen, the first start of a boot shows a binary
    // PPM for 2 s
    if start_up.is_none() && !std::path::Path::new("/tmp/oos-splash.done").exists() {
        let _ = std::fs::write("/tmp/oos-splash.done", b"");
        let mut cv = Canvas::new(ui::PANEL_W, ui::PANEL_H);
        if let Some(p) = SPLASH.iter().find_map(|p| std::fs::read(p).ok()).and_then(|b| store::ppm_into(&b, &mut cv)) {
            disp.present(&cv);
            eprintln!("oos-ui: power-on picture {}x{}", p.0, p.1);
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
}

/// The settings of the last run in this boot, those of the scope itself and the SSH folder.
#[cfg(target_os = "linux")]
fn restore_settings(ui: &mut Ui, safe: bool) {
    if safe {
        ui::startup_store::safe_start(ui);
    } else {
        restore_setup(ui);
    }
    // settings of the scope itself: NTP, time zone, Ethernet (/oos/system.conf)
    ui.load_system(sysconf::default_path());
    ui.set_ssh_dir(ssh::dir());
    if ssh::dev_access() {
        ui.set_ssh_dev(ssh::IMAGE_KEYS_DIR.into());
    }
}

#[cfg(target_os = "linux")]
fn restore_setup(ui: &mut Ui) {
    // settings survive a restart of oos-ui within one boot (rcS restarts it on the hardware after the cold boot)
    let setup_path = std::path::Path::new(SETUP_FILE);
    match std::fs::read_to_string(setup_path) {
        Ok(t) => {
            // what this build cannot take is left out, the rest stands (store::parse_setup_lenient)
            let (m, bad) = store::parse_setup_lenient(&t);
            for e in &bad {
                eprintln!("oos-ui: {}: left out: {}", SETUP_FILE, e);
            }
            ui.m = m;
            ui.sync_full();
            eprintln!("oos-ui: settings restored from {}", SETUP_FILE);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("oos-ui: {}: {}", SETUP_FILE, e),
    }
    // the own start's selection of the setup as it is on disk (`ui::startup_store::selection`)
    #[cfg(oos_board = "mho")]
    if let Err(e) = ui::startup_store::selection::publish(setup_path, || Ok(())) {
        eprintln!("oos-ui: could not publish the restored input selection: {e}");
    }
}

/// Applied after restoring settings and before the first acquisition step, also in host regressions.
#[cfg(any(target_os = "linux", test))]
fn memory_start(ui: &mut Ui, path: &std::path::Path) -> (oos_system::memory::Watchdog, oos_system::memory::RunLatch) {
    let latch = oos_system::memory::RunLatch::load(path);
    if latch.held() {
        ui.memory_hold(true);
        ui.toast("Process memory (RSS) exit: press RUN to resume");
    }
    let watchdog = if latch.held() { oos_system::memory::Watchdog::after_exit() } else { Default::default() };
    (watchdog, latch)
}

/// After commands and before acquisition; file errors leave STOP in effect instead of restarting unsafely.
#[cfg(any(target_os = "linux", test))]
fn memory_check(
    ui: &mut Ui,
    watchdog: &mut oos_system::memory::Watchdog,
    latch: &mut oos_system::memory::RunLatch,
    now: std::time::Duration,
    bytes: Option<u64>,
) -> oos_system::memory::Action {
    use oos_system::memory::Action;
    let run_requested = ui.take_memory_run();
    let mut action = watchdog.sample(now, bytes);
    match action {
        Action::Warn => ui.toast("Process memory (RSS) high"),
        Action::Stop | Action::WarnAndStop => ui.toast("Process memory (RSS) high: acquisition stopped"),
        Action::Exit => {
            if let Err(e) = latch.save() {
                eprintln!("oos-ui: memory RUN latch: {e}; staying stopped");
                action = Action::None;
            }
        }
        Action::None => {}
    }
    let resume = run_requested && !watchdog.recovering() && ui.m.run == model::RunState::Run;
    if resume && latch.held() {
        if let Err(e) = latch.run() {
            eprintln!("oos-ui: memory RUN latch: {e}; staying stopped");
            ui.m.run = model::RunState::Stop;
        }
    }
    if run_requested && watchdog.recovering() {
        ui.toast("RUN held: RSS still rising or awaiting a stable sample");
    }
    ui.memory_hold(watchdog.recovering() || latch.held() || (ui.memory_held() && !resume));
    action
}

/// The GPU's work in flight. Only the panel ticket owns a screenshot demand group.
#[cfg(target_os = "linux")]
struct GpuPending {
    panel: gpu::Ticket,
    buffer: usize,
    monitor: Option<(gpu::Ticket, usize)>,
    capture: Option<shots::panel::Capture>,
    /// what its picture shows, for the canvas it is read back into (`Reports::canvas`)
    shown: ui::report::Shown,
}

#[cfg(target_os = "linux")]
fn device_panel_read_back(live: &shots::Live, cv: &Canvas, capture: Option<shots::panel::Capture>) {
    if let Some(capture) = capture {
        capture.complete(cv);
    }
    live.picture_read_back(cv);
}

/// The frame loop of oos-ui on the scope: the screen, the panel and the monitor, the inputs, the network services and
/// the GPU, with the clocks of what it does now and then. The fields are in the reverse order of their making, so
/// they are dropped in the order the loop's variables were: the GPU helper before the display, `ui` last.
#[cfg(target_os = "linux")]
struct Device {
    memory: oos_system::memory::Watchdog,
    memory_t: std::time::Instant,
    memory_latch: oos_system::memory::RunLatch,
    exit_code: i32,
    /// the acquisition's release, once asked (a power action, the close): asked once, its verdict kept
    retirement: Option<retirement::Retirement>,
    start_up_t: std::time::Instant,
    gpu_pending: Option<GpuPending>,
    hdmi_gpu: Option<bool>,
    hdmi_base: usize,
    gl_head: Option<Canvas>,
    gl_view: GpuLayers,
    gl: GpuLayers,
    gpu_changed: bool,
    gpu_failed: bool,
    gpu_want: bool,
    gpu: Option<gpu::Gpu>,
    /// the helper between its start and its answer: the CPU draws meanwhile
    gpu_starting: Option<gpu::Starting>,
    frame_n: u64,
    hdmi_t: Option<std::time::Instant>,
    hdmi_cv: Option<Canvas>,
    hdmi: Option<drm::Display>,
    hdmi_on: bool,
    mdns_t: Option<std::time::Instant>,
    /// when the ports of web and SCPI were last tried again (`remote_services`)
    listen_t: Option<std::time::Instant>,
    mdns_now: Option<mdns::Config>,
    mdns: mdns::Mdns,
    remote_now: Option<[bool; 7]>,
    hislip: hislip::Server<scpi::Program>,
    vxi: vxi11::Server<scpi::Program>,
    scpi: scpi::Scpi,
    web: site::Web,
    /// the live picture of the web remote (`/screen.png`), handed the screens of the frame loop
    live: shots::Live,
    scpi_port: u16,
    web_port: u16,
    hislip_port: u16,
    scope: bool,
    eth_t: Option<std::time::Instant>,
    eth_t0: std::time::Instant,
    /// name servers from router advertisements, on the scope with `net.ipv6 = on` (rdnss.rs)
    rdnss: Option<oos_system::rdnss::Listener>,
    net_t: Option<std::time::Instant>,
    led_t: std::time::Instant,
    led_mask: u32,
    shot_n: u32,
    fps_n: i32,
    fps_t: std::time::Instant,
    last: std::time::Instant,
    /// `pacing.clock` in system.conf, and the flip clock's state (`pacing`)
    clock: pacing::Clock,
    pacer: pacing::Pacer,
    cv: Canvas,
    startup_store: ui::startup_store::Startup,
    setup_clock: std::time::Instant,
    setup_sample: std::time::Duration,
    start_up: Option<String>,
    inp: input::Inputs,
    disp: drm::Display,
    ui: Ui,
}

#[cfg(target_os = "linux")]
impl Device {
    /// The loop's state after the start-up phases: clocks, the network services as their switches and net.allow say,
    /// no monitor and no GPU yet.
    fn new(mut ui: Ui, disp: drm::Display, inp: input::Inputs, start_up: Option<String>, args: &[String]) -> Device {
        use std::time::Instant;
        let (memory, memory_latch) = memory_start(&mut ui, std::path::Path::new(oos_system::memory::LATCH_PATH));
        let card = sysconf::data_partition().then(|| std::path::PathBuf::from("/oos/oos-ui.setup"));
        let startup_store = ui::startup_store::Startup::spawn(SETUP_FILE.into(), card);
        ui.info = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| format!("Linux {}", s.trim()))
            .unwrap_or_default();
        let cv = Canvas::new(ui.scr.w, ui.scr.h);
        let last = Instant::now();
        let fps_t = Instant::now();
        let fps_n = 0;
        let shot_n = 0;
        let led_mask = u32::MAX;
        let led_t = Instant::now();
        let net_t: Option<Instant> = None;
        let eth_t0 = Instant::now();
        let eth_t: Option<Instant> = None;
        // the scope accepts VXI-11, a computer HiSLIP instead (the scope too with its switch); the scope announces
        // itself by name (mdns.rs below)
        let scope = on_scope();
        let (web_port, scpi_port) = (lan_port(args, "--web-port", 8080), lan_port(args, "--scpi-port", 5555));
        let hislip_port = lan_port(args, "--hislip-port", hislip::PORT);
        // who may update or control the scope over the network: net.allow (docs/network.md 6), read here at the start;
        // the servers share the list with Remote services > Allowed, which sets it after a change and runs the firewall
        // again
        let acl = ui.acl();
        acl.set(netacl::Acl::load(&sysconf::default_path()));
        if std::path::Path::new(remote::FIREWALL).exists() {
            ui.set_allow_runner(remote::script_runner());
        }
        let (web, scpi, vxi, hislip) = lan_servers(scope, args, &acl, ui.sys.remote_hislip);
        // System > Network > Remote services, as applied: web, SCPI, VXI-11, SSH and its password login, USB network,
        // HiSLIP (None: not yet, at the start)
        let remote_now: Option<[bool; 7]> = None;
        // the name on the network and the mDNS responder (mdns.rs), as applied; looked at once a second
        let mdns = mdns::Mdns::new(None);
        let mdns_now: Option<mdns::Config> = None;
        let mdns_t: Option<Instant> = None;
        let listen_t: Option<Instant> = None;
        // HDMI mirror: a monitor is looked for every 3 s and gets the panel picture at 15 frames/s (`--no-hdmi`: off)
        let hdmi_on = !args.iter().any(|a| a == "--no-hdmi");
        let hdmi: Option<drm::Display> = None;
        // the monitor's own picture (Display > HDMI = Waveform or Layout)
        let hdmi_cv: Option<Canvas> = None;
        let hdmi_t: Option<Instant> = None;
        let frame_n = 0u64;
        // System > Graphics = GPU: the helper, the layers of the panel and of the monitor's own layout, the monitor's
        // settings line; `gpu_failed`: the GPU did not start or failed, the CPU draws until the setting changes
        let gpu: Option<gpu::Gpu> = None;
        let gpu_starting: Option<gpu::Starting> = None;
        let (gpu_want, gpu_failed) = (false, false);
        // the GPU's start is told on screen only when the setting was changed, not at every power-on (GPU is the
        // default)
        let gpu_changed = false;
        let gl = GpuLayers::new(ui.scr.w, ui.scr.h);
        let gl_view = GpuLayers::new(1, 1);
        let gl_head: Option<Canvas> = None;
        // the monitor's buffers are the targets after the panel's (`start_gpu`: one per panel buffer, three). They were
        // 2 to 4 while the panel had two: the monitor's first buffer took the place of the panel's third, the GPU drew
        // the panel's picture into it, and the panel showed an old picture in its turn (both screens flickered with
        // HDMI and Graphics = GPU). None not yet, Some(false) they could not be taken
        let hdmi_base = disp.buffers();
        let hdmi_gpu: Option<bool> = None;
        let gpu_pending: Option<GpuPending> = None;
        // the first read at once (a complete start-up shows no screen at all)
        let start_up_t = Instant::now().checked_sub(std::time::Duration::from_millis(300)).unwrap_or_else(Instant::now);
        let clock = pacing::Clock::of(sysconf::value(&sysconf::fork_text(), "pacing.clock"));
        let pacer = pacing::Pacer::new(pacing::DIVISOR);
        eprintln!(
            "oos-ui: frame clock {:?} (panel {:.1} Hz, a step every {} vblanks)",
            clock,
            disp.refresh_hz(),
            pacing::DIVISOR
        );
        Device {
            memory,
            memory_t: Instant::now(),
            memory_latch,
            exit_code: 0,
            retirement: None,
            start_up_t,
            gpu_pending,
            hdmi_gpu,
            hdmi_base,
            gl_head,
            gl_view,
            gl,
            gpu_changed,
            gpu_failed,
            gpu_want,
            gpu,
            gpu_starting,
            frame_n,
            hdmi_t,
            hdmi_cv,
            hdmi,
            hdmi_on,
            mdns_t,
            listen_t,
            mdns_now,
            mdns,
            remote_now,
            hislip,
            vxi,
            scpi,
            web,
            live: Default::default(),
            scpi_port,
            web_port,
            hislip_port,
            scope,
            eth_t,
            eth_t0,
            rdnss: (scope && net6::enabled())
                .then(|| {
                    oos_system::rdnss::Listener::open(oos_system::rdnss::RESOLV, oos_system::rdnss::LEASE)
                        .map_err(|e| eprintln!("oos-ui: RDNSS: {}", e))
                        .ok()
                })
                .flatten(),
            net_t,
            led_t,
            led_mask,
            shot_n,
            fps_n,
            fps_t,
            last,
            clock,
            pacer,
            cv,
            startup_store,
            setup_clock: Instant::now(),
            setup_sample: std::time::Duration::ZERO,
            start_up,
            inp,
            disp,
            ui,
        }
    }

    /// One pass of the loop: the start-up file, the inputs and the network services; a frame when one is due.
    fn pass(&mut self) {
        self.start_up_file();
        self.inputs();
        self.remote_services();
        self.mdns_names();
        self.serve_lan();
        self.process_memory();
        if self.ui.asks.quit {
            return;
        }
        if self.flip_clock() {
            self.show_finished_frame();
        }
        if self.frame_due() {
            self.frame();
        }
    }

    /// The RSS read is periodic; the RUN hold also applies between samples.
    fn process_memory(&mut self) {
        use oos_system::memory::{rss, Action, RECOVERY_EXIT_CODE};
        let now = self.memory_t.elapsed();
        let bytes = self
            .memory
            .due(now)
            .then(|| std::fs::read_to_string("/proc/self/status").ok().and_then(|status| rss(&status)))
            .flatten();
        let action = memory_check(&mut self.ui, &mut self.memory, &mut self.memory_latch, now, bytes);
        if matches!(action, Action::Warn | Action::WarnAndStop) {
            eprintln!("oos-ui: process memory (RSS) warning: {bytes:?} bytes");
        }
        match action {
            Action::Stop | Action::WarnAndStop => {
                eprintln!("oos-ui: process memory (RSS) high: {bytes:?} bytes; stopping acquisition")
            }
            Action::Exit => {
                eprintln!(
                    "oos-ui: process memory (RSS) kept rising above the hard limit for five seconds; exiting {}",
                    RECOVERY_EXIT_CODE
                );
                self.exit_code = RECOVERY_EXIT_CODE;
                self.ui.asks.quit = true;
            }
            Action::None | Action::Warn => {}
        }
    }

    /// On the flip clock: the GPU helper's last frame, once it is done, collected and flipped from the loop, not at the
    /// start of the next frame: the loop waits for it with the remote services' sockets (`inputs`), so a command is
    /// answered meanwhile, and the next step finds nothing to wait for. Waited for inside the step, a frame of 10 to
    /// 16 ms on the GPU held every remote command at 100 us/div to 1 ms/div (*OPC? 13 instead of 1.3 ms, unit
    /// 2026-11-26).
    fn show_finished_frame(&mut self) {
        let Some(g) = self.gpu.as_mut().filter(|g| self.gpu_pending.is_some() && g.answered()) else { return };
        let Some(GpuPending { panel, buffer, monitor, capture, shown }) = self.gpu_pending.take() else { return };
        let mut mark = stages::Mark::now();
        let back = panel.reads();
        let r = (|| -> Result<(), String> {
            g.collect(panel, Some(&mut self.cv))?;
            if back {
                self.ui.reports.canvas = shown;
                device_panel_read_back(&self.live, &self.cv, capture);
            }
            self.disp.flip(buffer);
            if let Some((t2, b2)) = monitor {
                g.collect(t2, None)?;
                if let Some(h) = self.hdmi.as_mut() {
                    h.flip_scaled(b2);
                }
            }
            Ok(())
        })();
        mark.lap(stages::Stage::Show);
        if let Err(e) = r {
            self.cancel_panel_captures();
            (self.gpu, self.gpu_failed, self.hdmi_gpu) = (None, true, None);
            eprintln!("oos-ui: GPU frame: {}", e);
            self.ui.toast("GPU failed: drawing on the CPU");
        }
    }

    /// The frame clock on the panel's vblank: `pacing.clock = flip` and no monitor on HDMI (a refresh of its own).
    fn flip_clock(&self) -> bool {
        self.clock == pacing::Clock::Flip && self.hdmi.is_none()
    }

    /// Whether the next frame starts now (`pacing`); on the flip clock the vblank events are read and the next one is
    /// asked for first.
    fn frame_due(&mut self) -> bool {
        let now = std::time::Instant::now();
        // the panel's flip events: read by its charges on the timer, here and in the wait on the flip clock
        self.disp.read_in_step(!self.flip_clock());
        if !self.flip_clock() {
            return pacing::look(pacing::steps(), None, now, self.last, false);
        }
        self.disp.read_events(0);
        if let Some(seq) = self.disp.take_vblank() {
            self.pacer.vblank(seq, now);
        }
        self.disp.ask_vblank(self.pacer.next(), now);
        let fallbacks = self.pacer.fallbacks;
        // only the panel's flip holds a step: the GPU helper's last frame is waited for inside the step, after this
        // frame's layers are drawn (`frame`), so the two overlap as on the timer; held for the helper too, a step at
        // 10 us/div (19 ms) and its frame on the GPU (10 to 16 ms) no longer fitted into three vblanks (30.8 ms) and
        // the screen fell to 23 pictures a second (unit 2026-11-25)
        let busy = self.disp.flip_pending();
        // the step clock: the panel's period while its vblanks come, the timer's while the pacer has fallen back to it
        let hz = self.disp.refresh_hz();
        let due = pacing::look(pacing::steps(), Some((&mut self.pacer, hz)), now, self.last, busy);
        if self.pacer.fallbacks != fallbacks && self.pacer.fallbacks.is_power_of_two() {
            eprintln!("oos-ui: no vblank event for 50 ms: the frames on the timer ({} times)", self.pacer.fallbacks);
        }
        due
    }

    /// The start-up file, every 250 ms while the screen is up.
    fn start_up_file(&mut self) {
        use std::time::Instant;
        if let Some(p) = self
            .start_up
            .as_deref()
            .filter(|_| self.ui.start_up_active() && self.start_up_t.elapsed().as_millis() >= 250)
        {
            self.start_up_t = Instant::now();
            let up = std::fs::read_to_string("/proc/uptime")
                .ok()
                .and_then(|s| s.split_whitespace().next().and_then(|t| t.parse().ok()))
                .unwrap_or(0.0);
            self.ui.start_up_update(&std::fs::read_to_string(p).unwrap_or_default(), up);
        }
    }

    /// The inputs (waits up to the next frame, or until a remote command comes: `serve_lan` then answers it in this
    /// pass, not after the frame).
    fn inputs(&mut self) {
        let now = std::time::Instant::now();
        let mut wake = Vec::new();
        let wait = if self.flip_clock() {
            // the vblank's and the flip's events end the wait too, and the helper's answer to the last frame
            wake.push(self.disp.fd());
            if self.gpu_pending.is_some() {
                wake.extend(self.gpu.as_ref().map(|g| g.fd()));
            }
            self.pacer.wait(now, self.last)
        } else {
            pacing::timer_wait(now, self.last)
        };
        let wait_ms = wait.as_millis() as i32;
        self.scpi.wake_fds(&mut wake);
        self.vxi.wake_fds(&mut wake);
        self.hislip.wake_fds(&mut wake);
        for line_or_ev in self.inp.poll(wait_ms, &wake) {
            match line_or_ev {
                input::In::Ev(ev) => self.ui.handle(ev),
                input::In::Hid(e) => {
                    // a key that stands for a front-panel key: its command, as from the control FIFO
                    if let Some(c) = self.ui.hid(e) {
                        cmd::run(&mut self.ui, c);
                    }
                }
                input::In::Cmd(line) => {
                    if let cmd::Out::Shot(p) = cmd::run(&mut self.ui, &line) {
                        self.ui.asks.shot = Some(p);
                    }
                }
            }
        }
    }

    /// The ports the web page offers to the browser (SCPI, VXI-11, HiSLIP), as they are open now; on a computer the
    /// Remote services page shows VXI-11 and HiSLIP as they are, since there they do not follow their switches.
    fn offer_ports(&mut self) {
        let (vxi11, hislip_port) = (self.vxi.service_port().is_some(), self.hislip.port());
        self.web.offer(http::Offer { scpi_port: self.scpi.port(), vxi11, hislip_port, version: VERSION });
        if !self.scope {
            self.ui.computer_listeners(vxi11, hislip_port);
        }
    }

    /// The services follow their switches: the ports were opened at the start (HiSLIP as its switch was then), SSH
    /// (oos-ssh) and the USB network (oos-gadget) are started by rcS.
    fn remote_services(&mut self) {
        let s = &self.ui.sys;
        let want =
            [s.remote_web, s.remote_scpi, s.remote_vxi11, s.remote_ssh, s.ssh_password, s.usb_net, s.remote_hislip];
        if self.remote_now != Some(want) {
            let was = self.remote_now.unwrap_or([true, true, true, want[3], want[4], want[5], want[6]]);
            if want[0] != was[0] {
                self.web.set_open(want[0].then_some(self.web_port));
                if !want[0] {
                    self.live.web_closed();
                }
            }
            if want[1] != was[1] {
                self.scpi.set_open(want[1].then_some(self.scpi_port));
            }
            // VXI-11 needs port 111, which only the scope has free
            if want[2] != was[2] && self.scope {
                self.vxi.set_open(want[2]);
            }
            if want[3] != was[3] || want[4] != was[4] {
                ssh::apply(want[3]);
            }
            if want[5] != was[5] {
                gadget::apply();
            }
            if want[6] != was[6] {
                self.hislip.set_open(hislip_listens(self.scope, want[6]).then_some(self.hislip_port));
            }
            self.offer_ports();
            self.remote_now = Some(want);
        }
        // a port the oos-ui before this one still held at the start is tried again once a second, while its switch
        // is on: before, SCPI, the web page and HiSLIP stayed off until the next start (#212)
        if self.listen_t.is_none_or(|t| t.elapsed().as_secs() >= 1) {
            self.listen_t = Some(std::time::Instant::now());
            let web = want[0] && self.web.listen_again(self.web_port);
            let scpi = want[1] && self.scpi.listen_again(self.scpi_port);
            // HiSLIP too; its mDNS service follows within a second (`mdns_names` reads the listener)
            let hislip = hislip_again(&mut self.hislip, self.scope, want[6], self.hislip_port);
            if web || scpi || hislip {
                self.offer_ports();
            }
        }
    }

    /// The name on the network and the mDNS services, once a second.
    fn mdns_names(&mut self) {
        use std::time::Instant;
        if self.mdns_t.is_none_or(|t| t.elapsed().as_secs() >= 1) {
            self.mdns_t = Some(Instant::now());
            let c = mdns_services(
                self.ui.mdns_config(self.web_port, self.scpi_port),
                self.web.port(),
                self.vxi.service_port(),
                self.hislip.port(),
            );
            if self.mdns_now.as_ref() != Some(&c) {
                if self.mdns_now.as_ref().is_none_or(|o| o.name != c.name) {
                    hostname::set(&c.name);
                }
                self.mdns.set(c.clone());
                self.mdns_now = Some(c);
            }
        }
    }

    /// SCPI, VXI-11, HiSLIP and the web server.
    fn serve_lan(&mut self) {
        self.scpi.poll(&mut self.ui, &self.cv);
        self.vxi.poll_async(&mut |program| self.scpi.poll_program(&mut self.ui, &self.cv, program));
        self.hislip.poll_async(&mut |program| self.scpi.poll_program(&mut self.ui, &self.cv, program));
        for c in self.web.poll(&mut site::Ctx::new(&mut self.ui, &self.cv, &mut self.scpi).with_panel(&self.live)) {
            if let cmd::Out::Shot(p) = cmd::run(&mut self.ui, &c) {
                self.ui.asks.shot = Some(p);
            }
        }
    }

    /// A frame: the step of the screen, its picture on the GPU or the CPU, the monitor's, then the chores.
    fn frame(&mut self) {
        use std::time::Instant;
        let dt = self.last.elapsed().as_secs_f64().min(0.2);
        self.last = Instant::now();
        pacing::begin(pacing::steps(), self.flip_clock().then(|| (&self.pacer, self.disp.refresh_hz())), self.last);
        let t0 = Instant::now();
        // the stage clocks with their tails (`:SYSTem:PIPeline:STAGes?`, ADR 0088)
        let mut mark = stages::Mark::now();
        // the flips that completed retire their buffers before the step's merge reads the outputs' capacity (on the
        // timer clock nothing else has read their events since the last frame; on the flip clock `frame_due` did)
        self.disp.retire();
        if let Some(h) = self.hdmi.as_mut() {
            h.retire();
        }
        self.ui.step(dt);
        mark.lap(stages::Stage::Step);
        let t1 = Instant::now();
        self.ui.set_hdmi_present(self.hdmi.is_some());
        let hdmi_frame = self.hdmi.is_some() && (self.frame_n + 1).is_multiple_of(2);
        self.ui.hdmi.snap_want = hdmi_frame && self.ui.m.hdmi == model::HdmiMode::Waveform;
        self.gpu_follow();
        // the web page's picture: the screen the CPU draws next swaps out the shown one; with the GPU, `cv` changes
        // only when a picture comes back, and each one goes to the web page from there
        if self.gpu.is_some() {
            self.live.before_gpu_frame();
        } else {
            self.live.before_render(&mut self.cv, !self.ui.start_up_active());
        }
        let (drawn, hdmi_done) = self.gpu_frame(hdmi_frame);
        if !drawn {
            (self.ui.times.gpu, self.ui.times.gpu_screens) = (None, None);
            self.ui.render(&mut self.cv);
        }
        mark.lap(stages::Stage::Render);
        let t2 = Instant::now();
        if !drawn {
            self.disp.present(&self.cv);
            self.live.panel.presented(&self.cv, self.disp.holding());
        }
        self.frame_n += 1;
        self.hdmi_picture(hdmi_frame, hdmi_done);
        mark.lap(stages::Stage::Present);
        let t3 = Instant::now();
        self.hdmi_watch();
        self.ui.hdmi.out = self.hdmi.as_ref().map(|h| (h.width as u32, h.height as u32));
        let a = 0.05;
        self.ui.times.step += a * ((t1 - t0).as_secs_f32() * 1000.0 - self.ui.times.step);
        self.ui.times.render += a * ((t2 - t1).as_secs_f32() * 1000.0 - self.ui.times.render);
        self.ui.times.present += a * ((t3 - t2).as_secs_f32() * 1000.0 - self.ui.times.present);
        self.chores();
    }

    /// Release both the submitted and waiting readers before tearing down the renderer.
    fn cancel_panel_captures(&mut self) {
        self.gpu_pending = None;
        self.live.panel.cancel_queued();
    }

    /// System > Graphics: the helper follows the setting.
    fn gpu_follow(&mut self) {
        if self.ui.sys.gpu != self.gpu_want {
            self.gpu_changed = self.frame_n > 0;
            (self.gpu_want, self.gpu_failed) = (self.ui.sys.gpu, false);
            self.cancel_panel_captures();
            // a helper still starting is killed and reaped as a running one
            if self.gpu.take().is_some() | self.gpu_starting.take().is_some() {
                eprintln!("oos-ui: GPU off");
            }
            self.hdmi_gpu = None;
        }
        if !self.gpu_want || self.gpu.is_some() || self.gpu_failed {
            return;
        }
        // the helper opens Mesa and the GPU before it answers: the CPU draws until then. Its socket is not in the
        // wait of `inputs`: the answer would end every wait at once and the loop would spin until the next frame, so
        // it is taken here, once a frame, and the take-over comes at most one frame after it
        let started = match self.gpu_starting.take() {
            Some(s) => s.poll(std::time::Instant::now()),
            None => match start_gpu() {
                Ok(s) => gpu::Started::Waiting(s),
                Err(e) => gpu::Started::Failed(e),
            },
        };
        let r = match started {
            gpu::Started::Waiting(s) => {
                self.gpu_starting = Some(s);
                return;
            }
            gpu::Started::Ready(g) => gpu_targets(g, &self.disp),
            gpu::Started::Failed(e) => Err(e),
        };
        match r {
            Ok(g) => {
                eprintln!("oos-ui: GPU on");
                if self.gpu_changed {
                    self.ui.toast("Graphics: GPU");
                }
                self.gpu = Some(g);
            }
            Err(e) => {
                self.gpu_failed = true;
                eprintln!("oos-ui: GPU: {}", e);
                if self.gpu_changed {
                    self.ui.toast(&format!("No GPU ({}): drawing on the CPU", e));
                }
            }
        }
        self.hdmi_gpu = None;
    }

    /// The frame on the GPU when it runs: (drawn, the monitor's picture done); a failure hands the drawing back to
    /// the CPU.
    fn gpu_frame(&mut self, hdmi_frame: bool) -> (bool, bool) {
        use std::time::Instant;
        let mut drawn = false;
        let mut hdmi_done = false;
        if let Some(g) = self.gpu.as_mut() {
            let r: Result<(), String> = (|| {
                // the picture comes back only for someone who wants it: the web page, a screenshot, and twice a
                // second for SCPI and the rest; a screenshot and a report get the frame of their step
                let shot = self.ui.asks.picture_now();
                // and every frame for a monitor that gets the panel's picture from the CPU (its buffers could not be
                // given to the GPU), else it would show a picture up to half a second old
                let hdmi_cpu = self.hdmi.is_some() && self.hdmi_gpu == Some(false);
                let read = shot || self.live.picture_wanted() || self.frame_n.is_multiple_of(15) || hdmi_cpu;
                // 1. this frame's layers, while the GPU still puts the last one together
                let tl = Instant::now();
                self.gl.draw(&mut self.ui, self.cv.w, self.cv.h, false);
                let layers = tl.elapsed().as_secs_f32() * 1e3;
                // what this frame shows, for the canvas once its picture is read back (`/report.tar`)
                let shown_now = self.ui.shown();
                // 2. the last frame: shown once it is done (its picture into `cv` when it was asked for)
                let mut wait = 0.0;
                if let Some(GpuPending { panel, buffer, monitor, capture, shown }) = self.gpu_pending.take() {
                    let back = panel.reads();
                    g.collect(panel, Some(&mut self.cv))?;
                    if back {
                        self.ui.reports.canvas = shown;
                        device_panel_read_back(&self.live, &self.cv, capture);
                    }
                    wait += g.times.wait;
                    self.disp.flip(buffer);
                    if let Some((t2, b2)) = monitor {
                        g.collect(t2, None)?;
                        if let Some(h) = self.hdmi.as_mut() {
                            h.flip_scaled(b2);
                        }
                    }
                }
                // the monitor's buffers for the GPU, once per monitor (a message that is answered at once: only
                // with no frame in work)
                if let (Some(h), None) = (self.hdmi.as_ref(), self.hdmi_gpu) {
                    self.hdmi_gpu = Some(hdmi_targets(g, h, self.hdmi_base)?);
                }
                // 3. this frame to the GPU, into a buffer charged for it; a shot waits for it. With every buffer in use
                // the panel's picture holds, the monitor's too when the GPU makes it (not the CPU's copy of an older
                // `cv`), and a shot waits for a step whose frame was sent (`chores`)
                let Some(b) = self.disp.free() else {
                    hdmi_done = self.hdmi_gpu == Some(true) && hdmi_frame;
                    return Ok(());
                };
                let full = gfx::Rect::new(0, 0, self.cv.w, self.cv.h);
                let capture = self.live.panel.take();
                let tp =
                    g.submit(b, None, &[self.gl.quad(&self.ui, full, full, false, false)], read || capture.is_some())?;
                let copy = g.times.copy;
                let th = match (self.hdmi.as_mut(), self.hdmi_gpu, hdmi_frame) {
                    (Some(h), Some(true), true) => match h.free() {
                        Some(b2) => Some((
                            hdmi_gpu_frame(
                                &mut self.ui,
                                g,
                                &self.gl,
                                &mut self.gl_view,
                                &mut self.gl_head,
                                (h.width, h.height),
                                (self.hdmi_base + b2, false),
                            )?,
                            b2,
                        )),
                        None => None,
                    },
                    _ => None,
                };
                hdmi_done = th.is_some() || (self.hdmi_gpu == Some(true) && hdmi_frame);
                if shot {
                    g.collect(tp, Some(&mut self.cv))?;
                    self.ui.reports.canvas = shown_now;
                    device_panel_read_back(&self.live, &self.cv, capture);
                    self.disp.flip(b);
                    if let Some((t2, b2)) = th {
                        g.collect(t2, None)?;
                        if let Some(h) = self.hdmi.as_mut() {
                            h.flip_scaled(b2);
                        }
                    }
                } else {
                    self.gpu_pending =
                        Some(GpuPending { panel: tp, buffer: b, monitor: th, capture, shown: shown_now });
                }
                let t = g.times;
                self.ui.times.gpu = Some([layers, copy, wait, t.upload, t.draw, t.read]);
                self.ui.times.gpu_screens =
                    Some((t.panel, (self.hdmi.is_some() && self.hdmi_gpu == Some(true)).then_some(t.monitor)));
                Ok(())
            })();
            match r {
                Ok(()) => drawn = true,
                Err(e) => {
                    self.cancel_panel_captures();
                    (self.gpu, self.gpu_failed, self.hdmi_gpu, hdmi_done) = (None, true, None, false);
                    eprintln!("oos-ui: GPU frame: {}", e);
                    self.ui.toast("GPU failed: drawing on the CPU");
                }
            }
        }
        (drawn, hdmi_done)
    }

    /// The monitor's picture from the CPU, when the GPU did not make it: its own layout, the workspace, or the panel's.
    fn hdmi_picture(&mut self, hdmi_frame: bool, hdmi_done: bool) {
        if let Some(h) = self.hdmi.as_mut().filter(|_| hdmi_frame && !hdmi_done) {
            // the monitor's picture: its own layout, the workspace, or the panel's
            let size = match self.ui.m.hdmi {
                model::HdmiMode::Layout => ui::Screen::for_monitor(h.width, h.height),
                model::HdmiMode::Waveform if !self.ui.hdmi.snap.is_empty() => {
                    Some(ui::Screen { w: h.width, h: h.height })
                }
                _ => None,
            };
            match size {
                Some(s) => {
                    if self.hdmi_cv.as_ref().is_none_or(|c| (c.w, c.h) != (s.w, s.h)) {
                        self.hdmi_cv = None;
                    }
                    let hc = self.hdmi_cv.get_or_insert_with(|| Canvas::new(s.w, s.h));
                    if self.ui.m.hdmi == model::HdmiMode::Layout {
                        self.ui.render_view(hc);
                    } else {
                        hdmi_workspace(&self.ui, hc);
                    }
                    h.present_scaled(hc);
                }
                None => h.present_scaled(&self.cv),
            }
        }
    }

    /// A monitor is looked for every 3 s (`--no-hdmi`: never); one that was unplugged is closed.
    fn hdmi_watch(&mut self) {
        use std::time::Instant;
        if self.hdmi_on && self.hdmi_t.is_none_or(|t| t.elapsed().as_secs() >= 3) {
            self.hdmi_t = Some(Instant::now());
            match self.hdmi.take() {
                // a frame the helper still makes in it: closed once that is collected or the helper reaped, looked at
                // again next frame
                Some(h) if !h.connected() && h.in_gpu_work() => (self.hdmi, self.hdmi_t) = (Some(h), None),
                Some(h) if !h.connected() => {
                    eprintln!("oos-ui: HDMI disconnected");
                    h.close();
                    self.hdmi_cv = None;
                    // its buffers are no GPU targets any more
                    self.hdmi_gpu = None;
                }
                Some(h) => self.hdmi = Some(h),
                None => match self.disp.hdmi() {
                    Ok(h) => {
                        eprintln!("oos-ui: HDMI {}x{}", h.width, h.height);
                        self.hdmi = Some(h);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        // e.g. a mode the second VOP refuses: try again in 30 s, not every 3 s
                        eprintln!("oos-ui: HDMI: {}", e);
                        self.hdmi_t = Some(Instant::now() + std::time::Duration::from_secs(27));
                    }
                },
            }
        }
    }

    /// After each frame: LEDs, a screenshot, panel commands, power, the settings file, the network, the 10 Mbit/s
    /// watch and the frame rate.
    fn chores(&mut self) {
        use board::Board;
        use std::time::Instant;
        // LEDs: on change, and refreshed every 2 s (the MCU may have been reset)
        let lm = self.ui.leds();
        if lm != self.led_mask || self.led_t.elapsed().as_secs() >= 2 {
            self.inp.set_leds(lm);
            self.led_mask = lm;
            self.led_t = Instant::now();
        }
        // of a step whose picture went to the panel: a held one waits (its `cv` may be older, from the GPU)
        if let Some(p) = self.ui.asks.shot.take_if(|_| !self.disp.holding()) {
            save_shot(&mut self.ui, &self.cv, p, &mut self.shot_n);
        }
        if let Some(p) = self.ui.asks.report.take_if(|_| !self.disp.holding()) {
            save_report(&mut self.ui, &self.cv, &p);
        }
        for c in self.ui.asks.panel.drain(..) {
            self.inp.send(&board::board().panel_cmd(c));
        }
        if let Some(a) = self.ui.power.action.take() {
            self.flush_setup();
            let released = self.release_before_power();
            if released != Some(true) {
                // no power command: the panel's MCU would cut an acquisition that may still be running, or oos-ui
                // is ending (SIGTERM, SIGINT) and leaves the release to its close. No close of the card ran.
                match released {
                    None => eprintln!("oos-ui: power {:?} not sent: oos-ui is ending", a),
                    _ => {
                        eprintln!("oos-ui: power {:?} refused: the acquisition's release is not confirmed", a);
                        self.ui.toast("Power action refused: the acquisition's release is not confirmed");
                    }
                }
                self.ui.close_cancel();
                let card = sysconf::data_partition().then(|| "/oos/oos-ui.setup".into());
                self.startup_store = ui::startup_store::Startup::spawn(SETUP_FILE.into(), card);
            } else if power(&mut self.inp, a) {
                // The MCU did not cut power; storage is available again.
                let card = sysconf::data_partition().then(|| "/oos/oos-ui.setup".into());
                self.startup_store = ui::startup_store::Startup::spawn(SETUP_FILE.into(), card);
            } else {
                self.ui.toast("Setup saving is disabled; restart OOS to save changes");
            }
        }
        self.save_setup();
        if self.net_t.is_none_or(|t| t.elapsed().as_secs() >= 5) {
            let ui = &mut self.ui;
            let (first, all) = ipv4_addresses();
            (ui.net.iface, ui.net.addr) = first;
            ui.net.ifs = all;
            ui.net.fixed = std::path::Path::new("/tmp/oos-net.fallback").exists();
            ui.net.eth_link = std::fs::read_to_string("/sys/class/net/eth0/carrier").is_ok_and(|c| c.trim() == "1");
            self.net_t = Some(Instant::now());
        }
        if self.eth_t.is_none_or(|t| t.elapsed().as_secs() >= 1) {
            self.eth_t = Some(Instant::now());
            eth_watch(&mut self.ui, self.eth_t0.elapsed().as_secs_f64());
            if let Some(r) = &mut self.rdnss {
                r.poll(self.eth_t0.elapsed().as_secs_f64());
            }
        }
        self.fps_n += 1;
        if self.fps_t.elapsed().as_secs_f64() >= 1.0 {
            self.ui.counts.fps = self.fps_n as f32 / self.fps_t.elapsed().as_secs_f32();
            self.fps_n = 0;
            self.fps_t = Instant::now();
        }
    }

    /// Promote only after this exact setup runs stably; disk I/O stays on the bounded worker.
    fn save_setup(&mut self) {
        let now = self.setup_clock.elapsed();
        if now.saturating_sub(self.setup_sample).as_secs() >= 2 {
            self.setup_sample = now;
            observe_setup(&mut self.startup_store, &self.ui, now);
        }
    }

    fn flush_setup(&mut self) {
        self.startup_store.flush(store::setup_text(self.ui.setup_model()));
    }

    /// The acquisition released before the panel's MCU powers off or restarts, waited for at most `retirement::WAIT`
    /// (`ask_release`): whether the release is confirmed, true where nothing needs one; None when SIGTERM or SIGINT
    /// comes during the wait (it ends at once, the release is left to the close).
    fn release_before_power(&mut self) -> Option<bool> {
        self.ask_release();
        let Some(r) = &self.retirement else {
            return Some(true);
        };
        let deadline = std::time::Instant::now() + retirement::WAIT;
        let verdict = r.wait_unless(deadline, input::stop_requested).filter(|_| !input::stop_requested())?;
        Some(verdict.log())
    }

    /// The acquisition's release asked, once (`retire_acquisition`): one asked before is kept, to be waited for
    /// again, unless its worker did not start.
    fn ask_release(&mut self) {
        if self.retirement.as_ref().is_none_or(|r| !r.started()) {
            self.retirement = retire_acquisition(&self.ui);
        }
    }

    /// The end of oos-ui (quit, SIGTERM, the memory exit) within one deadline (`shutdown::close`, docs/boot.md
    /// "Closing oos-ui"): the acquisition's release asked first, the setup flushed, goodbyes on the network, LEDs off,
    /// every worker and the release waited for, then the monitor closed and the panel restored, once the GPU helper
    /// that draws into them is gone. Whether the acquisition's release is confirmed by then.
    fn close(self) -> bool {
        let Device {
            mut startup_store,
            mut mdns,
            mut inp,
            gpu,
            gpu_pending,
            gpu_starting,
            hdmi,
            disp,
            ui,
            live,
            web,
            scpi,
            vxi,
            hislip,
            retirement,
            ..
        } = self;
        let retirement = retirement.filter(retirement::Retirement::started).or_else(|| retire_acquisition(&ui));
        let text = store::setup_text(ui.setup_model());
        let report = shutdown::close(
            &shutdown::DEVICE,
            // the writer is dropped with its flush, so a writer that has nothing left to do is not waited for
            move |until| startup_store.flush_until(text, until),
            || {
                // goodbyes on the network
                let mut pending: Vec<_> = mdns.stopping().into_iter().collect();
                inp.set_leds(0);
                // the clocks' minimums as they were before RUN
                clockfloor::running(false);
                // the screen's job workers and services see their channels closed, the live picture's encoder its
                // end; a worker owns what it works on, so nothing it uses is freed here
                drop((ui, live, gpu_pending, web, scpi, vxi, hislip));
                pending.extend(shutdown::workers());
                pending.extend(gpu.map(gpu::Gpu::stopping));
                pending.extend(gpu_starting.map(gpu::Starting::stopping));
                pending.extend(retirement.as_ref().map(retirement::Retirement::pending));
                pending
            },
            disp,
            hdmi,
        );
        // the inputs' descriptors are closed by the kernel when the process ends, after the other parts are dropped
        inp.keep_open();
        retirement.is_none_or(|r| r.after_close(&report.left).log())
    }
}

/// The panel and the monitor at the end of oos-ui (`shutdown::close`).
#[cfg(target_os = "linux")]
impl shutdown::Display for drm::Display {
    fn close(self) {
        drm::Display::close(self)
    }
    fn restore(&mut self) {
        drm::Display::restore(self)
    }
    fn keep_open(self) {
        drm::Display::keep_open(self)
    }
}

#[cfg(any(target_os = "linux", test))]
fn observe_setup(startup: &mut ui::startup_store::Startup, ui: &Ui, now: std::time::Duration) {
    startup.observe(store::setup_text(ui.setup_model()), now, ui.start_up_succeeded());
}

/// The monitor's buffers as GPU targets from `base` on; false when one could not be taken.
#[cfg(target_os = "linux")]
fn hdmi_targets(g: &mut gpu::Gpu, h: &drm::Display, base: usize) -> Result<bool, String> {
    let mut ok = true;
    for i in 0..h.buffers() {
        let (fd, pitch) = h.export(i).map_err(|e| format!("HDMI export: {}", e))?;
        ok &= g
            .target_dmabuf(base + i, h.width, h.height, pitch, fd)
            .map_err(|e| eprintln!("oos-ui: GPU HDMI: {}", e))
            .is_ok();
    }
    Ok(ok)
}

/// Once a second: a link at 10 Mbit/s gets one more autonegotiation (System > Network > 10 Mbit retry, ethlink.rs).
#[cfg(target_os = "linux")]
fn eth_watch(ui: &mut Ui, now: f64) {
    let speed = ethlink::speed();
    match ui.net.eth.step(now, ethlink::carrier(), speed, ui.sys.eth_retry_10m) {
        Some(ethlink::Act::Restart) => {
            eprintln!(
                "oos-ui: {} up at 10 Mbit/s {}, restarting the autonegotiation ({} of {}; {})",
                ethlink::IFACE,
                ethlink::duplex(),
                ui.net.eth.tries,
                ethlink::MAX_TRIES,
                ethlink::mii_regs()
            );
            if let Err(e) = ethlink::restart() {
                eprintln!("oos-ui: {}: autonegotiation restart failed: {}", ethlink::IFACE, e);
            }
        }
        Some(ethlink::Act::Result(s)) => {
            let s = s.map_or("no speed".to_string(), |s| format!("{} Mbit/s", s));
            eprintln!(
                "oos-ui: {} after the restart: {} {} ({})",
                ethlink::IFACE,
                s,
                ethlink::duplex(),
                ethlink::mii_regs()
            );
        }
        None => {}
    }
}

/// The HDMI workspace: a settings line on top, below it the waveform area of the panel (plot and measurement rows,
/// without the bars and menus) scaled to the monitor with its aspect ratio.
fn hdmi_workspace(ui: &Ui, hc: &mut Canvas) {
    hc.clear(HDMI_BG);
    let body = ui.frame().body;
    let (sw, sh) = (ui.scr.w, body.h);
    if ui.hdmi.snap.len() < (sw * sh) as usize {
        return;
    }
    // the waveform area as large as it fits; the settings line in the band above it (at least 48 px)
    let head = 48.max((hc.h - hc.w * sh / sw) / 2);
    let fit = gfx::Fit::new(sw, sh, hc.w, hc.h - head);
    let stride = hc.w as usize;
    // the monitor is large: its header keeps the normal text size
    let f = font::Fonts::get(0);
    hc.text_in(&f.xl, gfx::Rect::new(0, 0, hc.w, head), 1, &ui.hdmi_header(), gfx::rgb(0xe6, 0xed, 0xf3));
    // `fit` centres in the rest: start at the band so the plot sits right under the settings line
    let top = (head as usize).saturating_sub(fit.y0) * stride;
    fit.scale(&ui.hdmi.snap, &mut hc.px[top..], stride);
}

/// The address to show in the top bar, and all of them, as (interface, address).
#[cfg(target_os = "linux")]
fn ipv4_addresses() -> ((String, String), Vec<(String, String)>) {
    let found = oos_system::ifaddrs::list()
        .into_iter()
        .filter(|e| e.has(libc::IFF_UP) && !e.has(libc::IFF_LOOPBACK))
        .filter_map(|e| e.v4().map(|a| (e.name.clone(), a, e.has(libc::IFF_RUNNING))))
        .collect();
    pick_addresses(found)
}

/// Orders the IPv4 addresses (interface, address, link) for the screen: an interface's link-local address
/// (169.254/16, what eth0 keeps when no DHCP server answers) after its others, so a page that shows one address per
/// interface shows the one set by DHCP or by hand. The top bar takes an interface with a link first (eth0 keeps its
/// fallback address without a cable), then an address that is not link-local, then the first.
fn pick_addresses(mut v: Vec<(String, std::net::Ipv4Addr, bool)>) -> ((String, String), Vec<(String, String)>) {
    v.sort_by_key(|a| a.1.is_link_local());
    let best = v.iter().enumerate().max_by_key(|(i, a)| (a.2, !a.1.is_link_local(), std::cmp::Reverse(*i)));
    let first = best.map(|(_, a)| (a.0.clone(), a.1.to_string())).unwrap_or_default();
    (first, v.into_iter().map(|a| (a.0, a.1.to_string())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: HiSLIP on the scope without its switch (it is not yet verified on a unit, ADR 0102), or a
    // switch that also closes HiSLIP on a computer, which has no VXI-11 in its place
    #[test]
    fn hislip_listens_on_a_computer_and_on_the_scope_only_with_its_switch() {
        assert!(hislip_listens(false, false) && hislip_listens(false, true));
        assert!(!hislip_listens(true, false) && hislip_listens(true, true));
    }

    // Break it catches: HiSLIP left closed after its port was held at the start (#212) while its switch says on, or
    // opened by the retry on a scope whose switch is off
    #[test]
    fn hislip_is_tried_again_while_it_should_listen() {
        let held = net6::tcp(0).unwrap();
        let port = held.local_addr().unwrap().port();
        let mut h = hislip::Server::<scpi::Program>::closed();
        h.set_open(hislip_listens(true, true).then_some(port));
        assert!(h.port().is_none() && !hislip_again(&mut h, true, true, port), "held");
        drop(held);
        assert!(!hislip_again(&mut h, true, false, port) && h.port().is_none(), "switch off: stays closed");
        assert!(hislip_again(&mut h, true, true, port) && h.port() == Some(port));
        assert!(!hislip_again(&mut h, false, false, port), "up already");
    }

    #[test]
    fn automatic_saving_without_a_startup_screen_is_admitted() {
        let dir = std::env::temp_dir().join(format!("oos-device-no-startup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("setup");
        let ui = ui::testkit::demo_ui();
        let mut startup = ui::startup_store::Startup::spawn(path.clone(), None);
        observe_setup(&mut startup, &ui, std::time::Duration::ZERO);
        observe_setup(&mut startup, &ui, std::time::Duration::from_secs(9));
        assert!(!startup.pending());
        observe_setup(&mut startup, &ui, std::time::Duration::from_secs(10));
        assert!(startup.pending());
        let expected = store::setup_text(ui.setup_model());
        startup.flush(expected.clone());
        assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_power_resumes_saving_unless_reopening_storage_fails() {
        assert!(resume_setup_storage(false, true, || panic!("close left storage writable")));
        assert!(resume_setup_storage(true, false, || panic!("RAM needs no reopen")));
        assert!(resume_setup_storage(true, true, || Ok("writable".into())));
        assert!(!resume_setup_storage(true, true, || Err("read only".into())));
    }

    #[test]
    fn failed_power_logs_when_storage_stayed_writable() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::failed_power_resumes_saving_unless_reopening_storage_fails", "--nocapture"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let log = String::from_utf8(output.stderr).unwrap();
        assert_eq!(log.matches("oos-ui: power did not go; setup storage stayed writable").count(), 2, "{log}");
    }

    #[test]
    fn device_promotion_preserves_an_unchanged_setup() {
        let dir = std::env::temp_dir().join(format!("oos-device-unchanged-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("setup");
        let mut ui = ui::testkit::demo_ui();
        ui.start_up_begin(None);
        ui.start_up_update(&oos_hal::bootstatus::line(1.0, "end", "", ""), 1.0);
        std::fs::write(&path, store::setup_text(ui.setup_model())).unwrap();
        let mut startup = ui::startup_store::Startup::spawn(path.clone(), None);
        // A write would fail: successful completion must mean no publication was submitted.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        observe_setup(&mut startup, &ui, std::time::Duration::ZERO);
        observe_setup(&mut startup, &ui, std::time::Duration::from_secs(10));
        assert!(!startup.pending());
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Break it catches: a release worker started for a thread that needs none (the DHO's, the MHO900 snapshot's), or
    // none for the MHO900's own path.
    #[test]
    fn only_a_run_named_as_released_in_order_starts_a_release() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>().into_iter();
        assert!(releases(Some("--mho-own"), args(&["oos-ui", "--hw", "--mho-own"])));
        assert!(!releases(Some("--mho-own"), args(&["oos-ui", "--hw"])), "the snapshot's thread");
        assert!(!releases(None, args(&["oos-ui", "--hw", "--mho-own"])), "a board whose thread needs none");
        #[cfg(oos_board = "dho")]
        assert_eq!(RELEASED_BY_ARG, None);
    }

    #[test]
    fn device_candidate_is_flushed_before_a_deliberate_exit() {
        let dir = std::env::temp_dir().join(format!("oos-device-flush-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ram = dir.join("ram");
        let card = dir.join("card");
        let ui = ui::testkit::demo_ui();
        let expected = store::setup_text(ui.setup_model());
        std::fs::write(&ram, "previous working setup").unwrap();
        let mut startup = ui::startup_store::Startup::spawn(ram.clone(), Some(card.clone()));
        observe_setup(&mut startup, &ui, std::time::Duration::ZERO);
        assert_eq!(std::fs::read_to_string(&ram).unwrap(), "previous working setup");
        startup.flush(expected.clone());
        assert_eq!(std::fs::read_to_string(&ram).unwrap(), expected);
        assert_eq!(std::fs::read_to_string(&card).unwrap(), expected);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stable_retained_memory_allows_each_explicit_run_and_growth_stops_it_again() {
        use oos_system::memory::{Action, HARD_BYTES};
        use std::time::Duration;
        for command in [":RUN", ":SING", "key", "single key"] {
            let scratch = oos_system::testkit::Scratch::new("memory-run");
            std::fs::create_dir(&scratch).unwrap();
            let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
            let (mut w, mut latch) = memory_start(&mut ui, &scratch.join("latch"));
            let high = HARD_BYTES + (100 << 20);
            let request = |ui: &mut Ui, scpi: &mut scpi::Scpi| {
                if command == "key" {
                    ui.key(crate::ui::key::RUNSTOP);
                } else if command == "single key" {
                    ui.key(crate::ui::key::SINGLE);
                } else {
                    crate::ui::testkit::q(scpi, ui, &cv, command);
                }
            };
            assert_eq!(memory_check(&mut ui, &mut w, &mut latch, Duration::ZERO, Some(high)), Action::WarnAndStop);
            request(&mut ui, &mut scpi);
            memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(1), Some(high + 1));
            assert_eq!(ui.m.run, model::RunState::Stop);
            assert!(crate::ui::testkit::toast_text(&ui).unwrap().contains("RUN held"));
            memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(2), Some(high + 1));
            assert_eq!(ui.m.run, model::RunState::Stop);
            // Recovery alone must not release automatic RUN assignments from other UI paths.
            assert!(ui.memory_held());
            ui.m.run = model::RunState::Run;
            memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(2), None);
            assert_eq!(ui.m.run, model::RunState::Stop);
            ui.m.run = model::RunState::Run;
            ui.step(0.0);
            assert_eq!(ui.m.run, model::RunState::Stop);
            request(&mut ui, &mut scpi);
            memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(2), None);
            assert_ne!(ui.m.run, model::RunState::Stop, "{command}");
            assert_eq!(memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(3), Some(high + 2)), Action::Stop);
            assert_eq!(ui.m.run, model::RunState::Stop);
        }
    }

    #[test]
    fn restart_after_a_memory_exit_does_not_acquire_until_run() {
        use oos_system::memory::{Action, HARD_BYTES, SOFT_BYTES};
        use std::time::Duration;
        let scratch = oos_system::testkit::Scratch::new("memory-restart");
        std::fs::create_dir(&scratch).unwrap();
        let path = scratch.join("latch");
        let mut ui = crate::ui::testkit::demo_ui();
        let (mut w, mut latch) = memory_start(&mut ui, &path);
        for second in 0..=5 {
            let action =
                memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(second), Some(HARD_BYTES + 1 + second));
            assert_eq!(
                action,
                if second == 0 {
                    Action::WarnAndStop
                } else if second == 5 {
                    Action::Exit
                } else {
                    Action::None
                }
            );
        }
        assert!(path.exists());
        // Repeated starts with a restored RUN setup still publish no acquisition request.
        for _ in 0..2 {
            let shared: board::HwShared = Default::default();
            let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
            ui.m.run = model::RunState::Run;
            let (mut w, mut latch) = memory_start(&mut ui, &path);
            for second in 0..10 {
                memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(second), Some(SOFT_BYTES - 1));
                // The acquisition boundary also holds changes made during a frame's other polls.
                ui.m.run = model::RunState::Run;
                ui.step(1.0 / 30.0);
                assert_eq!(ui.m.run, model::RunState::Stop);
                let g = shared.lock().unwrap();
                assert!(g.hold && g.want.is_none(), "a restart must not request even its first record");
            }
            assert!(latch.held() && path.exists());
        }
        let (mut w, mut latch) = memory_start(&mut ui, &path);
        ui.key(crate::ui::key::RUNSTOP);
        memory_check(&mut ui, &mut w, &mut latch, Duration::ZERO, Some(SOFT_BYTES));
        assert!(latch.held() && path.exists());
        assert_eq!(ui.m.run, model::RunState::Stop);
        // A setup recall or another automatic RUN assignment cannot clear the latch.
        ui.m.run = model::RunState::Run;
        memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(1), Some(SOFT_BYTES - 1));
        assert_eq!(ui.m.run, model::RunState::Stop);
        assert!(latch.held() && path.exists());
        ui.key(crate::ui::key::RUNSTOP);
        memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(2), Some(SOFT_BYTES - 1));
        assert!(!latch.held() && !path.exists());
        let mut fresh = crate::ui::testkit::demo_ui();
        assert!(!memory_start(&mut fresh, &path).1.held());
        assert_eq!(fresh.m.run, model::RunState::Run);
    }

    #[test]
    fn memory_latch_clear_failure_holds_stop_and_scpi_run_clears_a_valid_latch() {
        use oos_system::memory::SOFT_BYTES;
        use std::time::Duration;
        let scratch = oos_system::testkit::Scratch::new("memory-latch-clear");
        std::fs::create_dir(&scratch).unwrap();
        let path = scratch.join("latch");
        // A directory in the latch's place cannot be removed as a file.
        std::fs::create_dir(&path).unwrap();
        let (mut s, mut ui, cv) = crate::ui::testkit::scpi_session();
        let (mut w, mut latch) = memory_start(&mut ui, &path);
        for second in 0..2 {
            crate::ui::testkit::q(&mut s, &mut ui, &cv, ":RUN");
            memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(second), Some(SOFT_BYTES - 1));
            assert_eq!(ui.m.run, model::RunState::Stop);
            assert!(latch.held());
        }
        std::fs::remove_dir(&path).unwrap();
        for (second, command) in [(2, ":RUN"), (3, ":SING")] {
            latch.save().unwrap();
            ui.memory_hold(true);
            crate::ui::testkit::q(&mut s, &mut ui, &cv, command);
            memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(second), Some(SOFT_BYTES - 1));
            assert_eq!(ui.m.run, model::RunState::Run, "{command}");
            assert!(!latch.held() && !path.exists(), "{command}");
        }
    }

    #[test]
    fn memory_latch_write_failure_keeps_stop_instead_of_exiting() {
        use oos_system::memory::{Action, HARD_BYTES};
        use std::time::Duration;
        let scratch = oos_system::testkit::Scratch::new("memory-latch-error");
        let mut ui = crate::ui::testkit::demo_ui();
        let (mut w, mut latch) = memory_start(&mut ui, &scratch.join("missing-parent/latch"));
        for second in 0..=6 {
            let action =
                memory_check(&mut ui, &mut w, &mut latch, Duration::from_secs(second), Some(HARD_BYTES + 1 + second));
            assert_ne!(action, Action::Exit);
            assert_eq!(ui.m.run, model::RunState::Stop);
        }
    }

    #[test]
    fn spectrum_background_is_opt_in() {
        ANALYSIS_BACKGROUND.check_both_files();
        assert!(!ANALYSIS_BACKGROUND.of(None, ""));
        assert!(!ANALYSIS_BACKGROUND.of(None, "analysis.background = off"));
        assert!(ANALYSIS_BACKGROUND.of(None, "analysis.background = on"));
    }

    /// eth0 with the fallback address it took before the hand-set one (seen on a DHO924S, 2026-11-16): both the top
    /// bar and the Network page show the hand-set one.
    #[test]
    fn a_link_local_address_comes_after_the_others() {
        let a = |n: &str, ip: &str, link: bool| (n.to_string(), ip.parse::<std::net::Ipv4Addr>().unwrap(), link);
        let s = |n: &str, ip: &str| (n.to_string(), ip.to_string());
        let (first, all) = pick_addresses(vec![a("eth0", "169.254.1.1", true), a("eth0", "192.0.2.51", true)]);
        assert_eq!(first, s("eth0", "192.0.2.51"));
        assert_eq!(all, vec![s("eth0", "192.0.2.51"), s("eth0", "169.254.1.1")]);
        // only a link-local address: it is still shown
        assert_eq!(pick_addresses(vec![a("eth0", "169.254.1.2", true)]).0, s("eth0", "169.254.1.2"));
        // eth0 without a cable keeps its address, the WLAN with a link wins
        let v = vec![a("eth0", "192.168.1.20", false), a("wlan0", "192.168.177.64", true)];
        assert_eq!(pick_addresses(v).0, s("wlan0", "192.168.177.64"));
        // with a link on both: the address that is not link-local, else the first
        let v = vec![a("eth0", "169.254.9.9", true), a("wlan0", "192.168.177.64", true)];
        assert_eq!(pick_addresses(v).0, s("wlan0", "192.168.177.64"));
        let v = vec![a("eth0", "10.0.0.2", true), a("wlan0", "192.168.177.64", true)];
        assert_eq!(pick_addresses(v).0, s("eth0", "10.0.0.2"));
        assert_eq!(pick_addresses(Vec::new()).0, (String::new(), String::new()));
    }

    /// The HDMI workspace on a 1920 x 1080 monitor: settings line on top, the waveform area below without menus.
    #[test]
    fn hdmi_workspace_picture() {
        let mut ui = crate::ui::testkit::demo_ui();
        let mut cv = Canvas::new(ui::PANEL_W, ui::PANEL_H);
        ui.hdmi.snap_want = true;
        for _ in 0..10 {
            ui.step(1.0 / 30.0);
            ui.render(&mut cv);
        }
        let mut hc = Canvas::new(1920, 1080);
        hdmi_workspace(&ui, &mut hc);
        // the plot fills the width under the settings band (1024 x 486 -> 1920 x 911 under an 84-px band)
        assert_eq!(ui.hdmi.snap.len(), (ui.scr.w * ui.frame().body.h) as usize);
        assert!(ui.hdmi_header().contains("CH1 1 V/div"));
        if let Ok(d) = std::env::var("OOS_SHOT_DIR") {
            let _ = std::fs::write(format!("{}/hdmi-workspace.png", d), store::png_of(&hc));
        }
    }
}

// at the end, so the lines of the program keep their numbers (tools/scope-binaries.sh)
#[cfg(test)]
mod hostile;
