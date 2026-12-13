// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! System information page (System > System info): the unit (model, serial, capabilities, `oos_hal::model`),
//! software, temperatures with their limits (docs/protocols/board.md), load, the acquisition limits in effect
//! (standard or experimental, docs/models.md) and the current acquisition. Three columns, refreshed once a second
//! while open; a tap or a key closes it like a dialog.

use super::*;
use crate::board::{board, Board};

/// The page's state (ADR 0062): its rows while open (shown instead of the dialog lines), and when they were made.
#[derive(Default)]
pub(super) struct Page {
    pub rows: Option<[Vec<Row>; 3]>,
    pub t: f64,
}

pub(super) enum Row {
    /// section heading
    Head(String),
    /// label, value, value colour
    Kv(String, String, Rgb),
    /// full-width text, wrapped (overrides, warnings)
    Note(String, Rgb),
}

fn kv(k: &str, v: impl Into<String>) -> Row {
    Row::Kv(k.into(), v.into(), TEXT)
}

fn kvc(k: &str, v: impl Into<String>, c: Rgb) -> Row {
    Row::Kv(k.into(), v.into(), c)
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// Uptime "3 h 12 min" from /proc/uptime.
fn uptime() -> Option<String> {
    let s: f64 = read("/proc/uptime")?.split_whitespace().next()?.parse().ok()?;
    let (h, m) = ((s / 3600.0) as u64, ((s % 3600.0) / 60.0) as u64);
    Some(if h > 0 { format!("{} h {} min", h, m) } else { format!("{} min {} s", m, s as u64 % 60) })
}

/// (available, total) bytes of RAM from /proc/meminfo.
fn memory() -> Option<(u64, u64)> {
    let t = read("/proc/meminfo")?;
    let get = |k: &str| {
        t.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .map(|kb| kb * 1024)
    };
    Some((get("MemAvailable:")?, get("MemTotal:")?))
}

/// (free, total) bytes of the file system holding `path`.
fn disk(path: &str) -> Option<(u64, u64)> {
    crate::system::fs_stats(path).ok()
}

/// Current clock of CPU `n` in Hz (cpufreq).
fn cpu_hz(n: usize) -> Option<f64> {
    read(&format!("/sys/devices/system/cpu/cpu{}/cpufreq/scaling_cur_freq", n))?
        .parse::<f64>()
        .ok()
        .map(|khz| khz * 1e3)
}

fn bytes(b: u64) -> String {
    si_short(b as f64, "B")
}

/// The boot card's bus timing and the device tree's maximum (docs/boot.md): amber when the card runs slower than high
/// speed. Without a timing the line says why: the card off, removed, a log line the device tree contradicts, the log
/// still being read; `-` when there is nothing to read.
fn card_rows(r: &oos_hal::bootcard::Report) -> [Row; 2] {
    use oos_hal::bootcard::Source;
    let now = match (r.timing, r.source, r.clock) {
        (Some(t), Source::Ios, Some(hz)) => format!("{} {}", t.name(), si_trimmed(hz as f64, "Hz", 5)),
        (Some(t), Source::Log, _) => format!("{} (kernel log)", t.name()),
        (Some(t), ..) => t.name().to_string(),
        (None, Source::Ios, _) => "unknown (ios)".to_string(),
        (None, Source::Off, _) => "card off (ios)".to_string(),
        (None, Source::Removed, _) => "removed (kernel log)".to_string(),
        (None, Source::Conflict, _) => "log above max".to_string(),
        (None, Source::Pending, Some(_)) => "identifying card".to_string(),
        (None, Source::Pending, None) => "reading log".to_string(),
        (None, Source::Log | Source::None, _) => "-".to_string(),
    };
    let colour = match (r.timing, r.source) {
        (Some(_), _) if r.below_hs() => AMBER,
        (Some(_), _) => TEXT,
        (None, Source::Conflict) => AMBER,
        (None, _) => DIM,
    };
    [kvc("Card bus", now, colour), kvc("Card bus max", r.max.map_or("-", |t| t.name()), TEXT)]
}

/// What the owner asked of the boot card (`boot.card_bus`, docs/boot.md, "The SDR104 trial receipt") and what this
/// start made of it; the `Card bus` row says what the card negotiated. `trial`: this start is a card trial; `found`:
/// its receipt; `running`: the running build. Amber when the build's attempts are used up.
fn card_asked_row(
    setting: oos_hal::cardmode::Setting,
    trial: bool,
    found: &oos_hal::cardmode::Found,
    running: Option<&str>,
) -> Row {
    use oos_hal::cardmode::{Found, Setting, ATTEMPTS};
    const K: &str = "Card bus asked";
    let ours = match found {
        Found::Valid(r) if Some(r.build.trim()) == running.map(str::trim) => Some(r.attempt),
        _ => None,
    };
    match (setting, trial, ours) {
        (Setting::Hs, ..) => kv(K, "HS"),
        (Setting::Sdr104, true, Some(n)) => kv(K, format!("SDR104 trial {n}")),
        (Setting::Sdr104, true, None) => kv(K, "SDR104 trial"),
        (Setting::Sdr104, false, Some(n)) if n >= ATTEMPTS => kvc(K, format!("SDR104: HS ({n} failed)"), AMBER),
        (Setting::Sdr104, false, _) => kvc(K, "SDR104: HS", DIM),
    }
}

/// The rows of the last start of the acquisition board: a failure's reason (`Board::start_failure`), or what an
/// orderly release left (`Board::start_release`: not a failure, but the supplies it left on), and its warnings
/// (`Board::start_warnings`), under their own heading; none when it neither failed, was released nor warned.
fn start_rows(failure: Option<String>, release: Option<String>, warnings: Vec<String>) -> Vec<Row> {
    if failure.is_none() && release.is_none() && warnings.is_empty() {
        return Vec::new();
    }
    let mut rows = vec![Row::Head("Acquisition start".into())];
    rows.extend(failure.map(|why| Row::Note(format!("failed: {}", why), RED)));
    rows.extend(release.map(|what| Row::Note(format!("released: {}", what), AMBER)));
    rows.extend(warnings.into_iter().map(|w| Row::Note(w, AMBER)));
    rows
}

/// Colour of a temperature against a warning and a limit.
fn temp_col(t: f32, warn: f32, limit: f32) -> Rgb {
    if t >= limit {
        RED
    } else if t >= warn {
        AMBER
    } else {
        GREEN
    }
}

impl Ui {
    /// Opens the page (System > System info).
    pub(super) fn sysinfo_open(&mut self) {
        self.sysinfo.rows = Some(self.sysinfo_rows());
        self.sysinfo.t = self.now;
        // the dialog marker: every path that closes a dialog (tap, key) closes the page too
        self.dialog = Some(Vec::new());
    }

    /// Per frame: refresh once a second while open; forget the page once its dialog was closed.
    pub(super) fn sysinfo_poll(&mut self) {
        if self.dialog.is_none() {
            self.sysinfo.rows = None;
        } else if self.sysinfo.rows.is_some() && self.now - self.sysinfo.t >= 1.0 {
            self.sysinfo.rows = Some(self.sysinfo_rows());
            self.sysinfo.t = self.now;
        }
    }

    pub(super) fn sysinfo_rows(&self) -> [Vec<Row>; 3] {
        let p = oos_hal::model::platform();
        let (c, l, base) = (&p.caps, &p.limits, oos_hal::model::Limits::standard());
        let readings = self.src.hw_board();
        let a = self.sysinfo_unit(p, c, readings);
        let b = sysinfo_temps(readings);
        let d = self.sysinfo_limits(p, c, l, &base);
        [a, b, d]
    }

    /// Column 1 of System info: the unit and its software.
    fn sysinfo_unit(
        &self,
        p: &oos_hal::model::Platform,
        c: &oos_hal::model::Caps,
        readings: Option<(u32, Option<(f32, f32)>)>,
    ) -> Vec<Row> {
        let mut a = vec![Row::Head("Unit".into())];
        a.push(kv("Model", format!("Rigol {}", c.name)));
        a.push(kv("Serial", p.serial.clone().unwrap_or("-".into())));
        a.push(kv("MAC", p.mac.clone().unwrap_or("-".into())));
        a.push(kv("Series", c.series));
        a.push(kv("Rated bandwidth", format!("{} MHz", c.rated_bw_mhz)));
        a.push(kv("Analog channels", c.channels.to_string()));
        a.push(kv("Logic analyser", yes_no(c.la)));
        a.push(kv("Generator", yes_no(c.has_gen())));
        a.push(kv("EXT trigger", yes_no(c.ext_trig)));
        a.push(match p.source {
            oos_hal::model::Source::Vendor => kvc("Identified", "vendor.bin", GREEN),
            oos_hal::model::Source::Forced => kvc("Identified", "forced (--model / limits.conf)", AMBER),
            oos_hal::model::Source::Assumed => kvc("Identified", "assumed (no vendor.bin)", AMBER),
        });
        if !p.unit.is_empty() {
            // capabilities of this unit from the image (/etc/oos/limits.conf), not experimental
            a.push(kv("Unit defaults", p.unit.join(", ")));
        }
        a.push(Row::Head("Software".into()));
        a.push(kv("OOS", format!("oos-ui {}", env!("CARGO_PKG_VERSION"))));
        a.push(kv("Kernel", if self.info.is_empty() { "-".to_string() } else { self.info.clone() }));
        a.push(match readings {
            Some((0, _)) => kvc("FPGA", "not reached", AMBER),
            Some((v, _)) if v == board().fpga_version() => kv("FPGA", format!("{:#010x}", v)),
            Some((v, _)) => kvc("FPGA", format!("{:#010x} (unexpected)", v), RED),
            None => kv("FPGA", "-"),
        });
        a.extend(card_rows(&crate::bootcard::report()));
        {
            use oos_hal::cardmode;
            let asked =
                crate::sysconf::Flag { key: cardmode::SETTING_KEY, env: None, on: cardmode::SETTING_SDR104 }.get();
            let setting = if asked { cardmode::Setting::Sdr104 } else { cardmode::Setting::Hs };
            let trial = cardmode::trial_start(&oos_hal::update::kexec::running_cmdline());
            let found = cardmode::load(std::path::Path::new(cardmode::RECEIPT_PATH));
            a.push(card_asked_row(setting, trial, &found, oos_hal::update::running_build().as_deref()));
        }
        a.push(kv("Uptime", uptime().unwrap_or("-".into())));
        a.push(if self.net.addr.is_empty() {
            kvc("Network", "not connected", DIM)
        } else {
            kv("Network", self.net.addr.clone())
        });
        a.push(kv("Source", format!("{}  {:.0} fps", self.src.name(), self.counts.fps)));
        a
    }

    /// Column 3 of System info: the limits in effect, the acquisition now, overrides and warnings.
    fn sysinfo_limits(
        &self,
        p: &oos_hal::model::Platform,
        c: &oos_hal::model::Caps,
        l: &oos_hal::model::Limits,
        base: &oos_hal::model::Limits,
    ) -> Vec<Row> {
        let src = if p.experimental() { "standard + limits.conf" } else { "standard" };
        let mut d = vec![Row::Head(format!("Limits ({})", src))];
        // values that differ from the standard limits in amber (experimental)
        let mark = |same: bool| if same { TEXT } else { AMBER };
        // one row per channel count: max. sample rate and memory depth per channel (LA on: depth only)
        for (i, name) in ["1 channel", "2 channels", "3-4 channels"].iter().enumerate() {
            let same = l.max_srate[i] == base.max_srate[i] && l.max_mem[i] == base.max_mem[i];
            d.push(kvc(
                name,
                format!("{}  {}", si_trimmed(l.max_srate[i], "Sa/s", 5), si_trimmed(l.max_mem[i] as f64, "pts", 5)),
                mark(same),
            ));
        }
        if c.la {
            let la = l.max_mem_la.iter().map(|&x| si_trimmed(x as f64, "", 5)).collect::<Vec<_>>().join("/");
            d.push(kvc("With LA", format!("{} pts", la.replace(' ', "")), mark(l.max_mem_la == base.max_mem_la)));
        }
        if c.has_gen() {
            let (g, n) = (l.afg_max_hz, base.afg_max_hz);
            d.push(kvc("Generator sine", si_trimmed(g.sine, "Hz", 5), mark(g.sine == n.sine)));
            d.push(kvc(
                "square / pulse",
                format!("{} / {}", si_short(g.square, "Hz"), si_short(g.pulse, "Hz")),
                mark(g.square == n.square && g.pulse == n.pulse),
            ));
            d.push(kvc("ramp", si_short(g.ramp, "Hz"), mark(g.ramp == n.ramp)));
        }
        d.push(kv("ADC clock", si_trimmed(l.adc_clock_hz, "Hz", 5)));
        if self.overclock.hz != l.adc_clock_hz {
            d.push(kvc("after power off and on", si_trimmed(self.overclock.hz, "Hz", 5), AMBER));
        }
        if c.has_gen() {
            d.push(kv("Generator clock", si_trimmed(l.afg_clock_hz, "Hz", 5)));
        }
        d.push(Row::Head("Acquisition now".into()));
        d.push(kv("Channels on", format!("{} of {}", self.m.n_on(), n_ch())));
        let (sr, depth) = self.src.rate_depth(&self.m);
        d.push(kv("Sample rate", si_short(sr, "Sa/s")));
        d.push(kv("Record", si_short(depth as f64, "pts")));
        d.push(kv("Waveforms/s", format!("{:.0}", self.counts.wfm_rate)));
        d.push(kv("Waveforms", fmt_count(self.counts.wfm_total as f64)));
        let (acq, used, dropped) = crate::board::pipe::counters().read();
        if acq > 0 {
            d.push(kv(
                "Frames used",
                format!(
                    "{} of {} ({} dropped)",
                    fmt_count(used as f64),
                    fmt_count(acq as f64),
                    fmt_count(dropped as f64)
                ),
            ));
            // short time bases measure the interpolated record: those frames stay out of the statistics
            let measured = crate::board::pipe::counters().measured.load(std::sync::atomic::Ordering::Relaxed);
            d.push(kv(
                "Frames in statistics",
                format!("{} of {} (not at short time bases)", fmt_count(measured as f64), fmt_count(used as f64)),
            ));
        }
        d.push(kv("Screen", format!("{:.0} fps", self.counts.fps)));
        if p.experimental() {
            d.push(Row::Head("Experimental limits".into()));
            d.extend(p.overrides.iter().map(|o| Row::Note(o.clone(), AMBER)));
        }
        if !p.warnings.is_empty() {
            d.push(Row::Head("Warnings".into()));
            d.extend(p.warnings.iter().map(|w| Row::Note(w.clone(), AMBER)));
        }
        d.extend(start_rows(board().start_failure(), board().start_release(), board().start_warnings()));
        if let Some(warning) = board().acquisition_warning() {
            d.push(Row::Note(warning.into(), AMBER));
        }
        d
    }

    pub(super) fn draw_sysinfo(&self, cv: &mut Canvas) {
        let Some(cols) = &self.sysinfo.rows else { return };
        let f = self.fonts();
        let scr = self.scr.rect();
        cv.blend(scr, rgb(0, 0, 0), 140);
        let r = scr.inset(10);
        cv.framed(r, 8, 2, ACCENT, 7, DLG_BG);
        let top = Rect::new(r.x + 16, r.y + 8, r.w - 32, 30);
        cv.text_in(&f.lb, top, 0, "System information", ACCENT);
        cv.text_in(&f.s, top, 2, "updated every second \u{b7} tap to close", DIM);
        let gap = 18;
        // line heights from the fonts (19, 20 and 17 px at the normal text size)
        let (head_h, note_h) = (f.mb.size + 6, f.s.size + 5);
        for (i, col) in cols.iter().enumerate() {
            let (cw, kw) = self.sysinfo_room(col);
            let kv_h = self.sysinfo_kv_h(col);
            let x = r.x + 16 + i as i32 * (cw + gap);
            let mut y = r.y + 44;
            cv.set_clip(Rect::new(x, r.y, cw, r.h - 4));
            for row in col {
                match row {
                    Row::Head(t) => {
                        y += 6;
                        cv.text_in(&f.mb, Rect::new(x, y, cw, head_h), 0, t, ACCENT);
                        cv.hline(x, x + cw, y + head_h + 1, LINE);
                        y += head_h + 6;
                    }
                    Row::Kv(k, v, c) => {
                        cv.text_in(&f.s, Rect::new(x, y, kw, kv_h - 1), 0, k, DIM);
                        // a value that would be cut off takes a smaller size
                        let vf = if self.m.text_size == TextSize::Normal {
                            &f.m
                        } else {
                            super::fit_font(&[&f.m, &f.s, &crate::font::Fonts::get(0).m], cw - kw, v)
                        };
                        cv.text_in(vf, Rect::new(x + kw, y, cw - kw, kv_h - 1), 0, v, *c);
                        y += kv_h;
                    }
                    Row::Note(t, c) => {
                        for line in note_lines(&f.s, t, cw) {
                            cv.text_in(&f.s, Rect::new(x, y, cw, note_h), 0, &line, *c);
                            y += note_h;
                        }
                    }
                }
            }
            cv.no_clip();
        }
    }

    /// A column of System info as `draw_sysinfo` lays it out: its key-value rows, the height of its other rows
    /// (headings, wrapped notes), and the room below its top before the page's clip.
    fn sysinfo_extent(&self, col: &[Row]) -> (i32, i32, i32) {
        let f = self.fonts();
        let (cw, _) = self.sysinfo_room(col);
        let (kvs, other) = col.iter().fold((0, 0), |(kvs, other), row| match row {
            Row::Head(_) => (kvs, other + f.mb.size + 6 + 12),
            Row::Kv(..) => (kvs + 1, other),
            Row::Note(t, _) => (kvs, other + (f.s.size + 5) * note_lines(&f.s, t, cw).len() as i32),
        });
        // the rows start 44 px below the frame's top; the clip ends 4 px above its bottom
        (kvs, other, self.scr.rect().inset(10).h - 4 - 44)
    }

    /// The line height of a column's key-value rows: the text size's own, closed up as far as the normal size's when
    /// the column would otherwise reach below the page's clip and lose its last rows (on a unit at Larger the
    /// temperatures column, with its two thermal zones, the FPGA's voltage, the load and the clocks).
    fn sysinfo_kv_h(&self, col: &[Row]) -> i32 {
        let own = self.fonts().m.size + 5;
        let least = crate::font::Fonts::get(0).m.size + 5;
        let (kvs, other, room) = self.sysinfo_extent(col);
        if kvs == 0 || other + kvs * own <= room {
            return own;
        }
        ((room - other) / kvs).clamp(least.min(own), own)
    }
}

/// A note's lines, wrapped at words to a column `cw` wide.
fn note_lines(font: &crate::font::Font, t: &str, cw: i32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for w in t.split(' ') {
        let cand = if line.is_empty() { w.to_string() } else { format!("{} {}", line, w) };
        if font.width(&cand) > cw && !line.is_empty() {
            lines.push(std::mem::replace(&mut line, w.to_string()));
        } else {
            line = cand;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Column 2 of System info: temperatures with their limits, and the load.
fn sysinfo_temps(readings: Option<(u32, Option<(f32, f32)>)>) -> Vec<Row> {
    let mut b = vec![Row::Head("Temperatures".into())];
    let zones = board().thermal_zones();
    let (soc, fpga) = board().temp_limits();
    for z in &zones {
        let name = match z.name.as_str() {
            "cpu-thermal" | "soc-thermal" => "SoC (CPU)".to_string(),
            "gpu-thermal" => "SoC (GPU)".to_string(),
            n => n.trim_end_matches("-thermal").to_string(),
        };
        b.push(kvc(&name, format!("{:.1} \u{b0}C", z.temp), temp_col(z.temp, 70.0, soc)));
    }
    if zones.is_empty() {
        b.push(kvc("SoC", "-", DIM));
    }
    match readings.and_then(|b| b.1) {
        Some((t, v)) => {
            b.push(kvc("FPGA die", format!("{:.1} \u{b0}C", t), temp_col(t, fpga - 10.0, fpga)));
            b.push(kvc("FPGA VCCINT", format!("{:.3} V", v), if (0.95..=1.05).contains(&v) { TEXT } else { AMBER }));
        }
        None => b.push(kvc("FPGA die", "-", DIM)),
    }
    b.push(kv("Fan", board().fan()));
    b.push(Row::Head("Temperature limits".into()));
    b.push(kv("SoC throttling", "70 / 85 \u{b0}C (kernel)"));
    b.push(kv("SoC alarm", format!("{:.0} \u{b0}C", soc)));
    b.push(kv("FPGA alarm", format!("{:.0} \u{b0}C", fpga)));
    b.push(Row::Head("Load".into()));
    if let Some(la) = read("/proc/loadavg") {
        b.push(kv("CPU load", la.split_whitespace().take(3).collect::<Vec<_>>().join("  ")));
    }
    if let (Some(lo), Some(hi)) = (cpu_hz(0), cpu_hz(4)) {
        b.push(kv("CPU clock", format!("A53 {}  A72 {}", si_short(lo, "Hz"), si_short(hi, "Hz"))));
    }
    match memory() {
        Some((avail, total)) => b.push(kv("RAM", format!("{} free of {}", bytes(avail), bytes(total)))),
        None => b.push(kvc("RAM", "-", DIM)),
    }
    match disk("/oos") {
        Some((free, total)) => b.push(kvc(
            "/oos",
            format!("{} free of {}", bytes(free), bytes(total)),
            if free < total / 20 { AMBER } else { TEXT },
        )),
        None => b.push(kvc("/oos", "-", DIM)),
    }
    b.extend(profile_rows(board().profile(), agreement()));
    b
}

/// What the kernel reports of the cores against the board's profile, read once.
fn agreement() -> &'static crate::board::profile::Agreement {
    static A: std::sync::OnceLock<crate::board::profile::Agreement> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        board().profile().check(&crate::board::profile::read(std::path::Path::new("/sys/devices/system/cpu")))
    })
}

/// The draw pipeline's profile (ADR 0088 decision 9): the clusters, a worker's cache budget, line and vector, whether
/// the kernel agrees and how many service terms are measured. Declared by the board and shown here; nothing is sized
/// from it yet.
fn profile_rows(p: &crate::board::profile::Profile, seen: &crate::board::profile::Agreement) -> Vec<Row> {
    use crate::board::profile::Agreement;
    let kib = |b: usize| if b >= 1 << 20 { format!("{}M", b >> 20) } else { format!("{}K", b >> 10) };
    let mut b = vec![Row::Head("Pipeline profile".into())];
    let count = |n: usize| if n == 0 { "?".to_string() } else { n.to_string() };
    let cores = p
        .clusters
        .iter()
        .map(|c| format!("{}{} x {}/{}", count(c.cores), if c.big { " big" } else { "" }, kib(c.l1d), kib(c.l2)));
    b.push(kv("Cores (L1d/L2)", cores.collect::<Vec<_>>().join(", ")));
    let (l1, l2) = p.worker_budget();
    b.push(kv("Worker budget", format!("L1d {}, L2 share {}", kib(l1), l2.map_or("?".to_string(), kib))));
    b.push(kv("Line, vector", format!("{} B, {} B", p.line, p.vector)));
    b.push(match seen {
        Agreement::Agrees { complete: true } => kvc("Kernel's view", "agrees", GREEN),
        Agreement::Agrees { complete: false } => kvc("Kernel's view", "cores agree, no cache sizes", TEXT),
        Agreement::Differs(m) => kvc("Kernel's view", mismatch(m), AMBER),
        Agreement::Unread => kvc("Kernel's view", "not read", DIM),
    });
    let (m, n) = p.service.measured();
    b.push(kvc("Service terms", format!("{} of {} measured", m, n), if m == n { TEXT } else { DIM }));
    b
}

/// A mismatch of the kernel's view in a few words: the kernel's value first, then the profile's.
fn mismatch(m: &crate::board::profile::Mismatch) -> String {
    use crate::board::profile::Mismatch;
    match *m {
        Mismatch::Kinds { seen, profile } => format!("{} core kinds, not {}", seen, profile),
        Mismatch::Cores { capacity, seen, profile } => format!("{} cores at {}, not {}", seen, capacity, profile),
        Mismatch::Caches { capacity } => format!("caches differ at {}", capacity),
        Mismatch::Line { seen, profile } => format!("{} B lines, not {}", seen, profile),
    }
}

impl Ui {
    /// The room for a value in a column of System info (`draw_sysinfo`): the column's width less its keys'.
    fn sysinfo_room(&self, col: &[Row]) -> (i32, i32) {
        let f = self.fonts();
        let r = self.scr.rect().inset(10);
        let cw = (r.w - 32 - 2 * 18) / 3;
        // the larger text sizes: the keys as wide as they need, the rest for the values
        let kw = if self.m.text_size == TextSize::Normal {
            cw * 2 / 5
        } else {
            col.iter()
                .map(|row| if let Row::Kv(k, ..) = row { f.s.width(k) + 10 } else { 0 })
                .max()
                .unwrap_or(0)
                .min(cw / 2)
        };
        (cw, kw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(oos_board = "dho")]
    fn opens_refreshes_and_closes_like_a_dialog() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.activate(Item::SysInfo);
        assert!(ui.sysinfo.rows.is_some() && ui.dialog.is_some());
        let rows = ui.sysinfo.rows.as_ref().unwrap();
        // unit, temperatures, limits; the default platform is the DHO924S with the standard limits
        assert!(rows.iter().all(|c| !c.is_empty()));
        assert!(rows[0].iter().any(|r| matches!(r, Row::Kv(k, v, _) if k == "Model" && v.contains("DHO924S"))));
        assert!(rows[2]
            .iter()
            .any(|r| matches!(r, Row::Kv(k, v, _) if k == "3-4 channels" && v == "312.5 MSa/s  31.25 Mpts")));
        let mut cv = Canvas::new(PANEL_W, PANEL_H);
        ui.render(&mut cv);
        // any key closes it; the next frame forgets the rows
        ui.key(key::RUNSTOP);
        ui.step(0.02);
        assert!(ui.dialog.is_none() && ui.sysinfo.rows.is_none());
    }

    // Break it catches: a failed start of the board left out of System info, a start that did not fail shown there, an
    // orderly release shown as a failure.
    #[test]
    fn a_failed_start_of_the_board_shows_its_reason() {
        let rows = start_rows(Some("the bring-up stopped at clock: PLL2 not locked".into()), None, Vec::new());
        assert!(matches!(&rows[..], [Row::Head(h), Row::Note(n, c)]
            if h == "Acquisition start" && n == "failed: the bring-up stopped at clock: PLL2 not locked" && *c == RED));
        assert!(start_rows(None, None, Vec::new()).is_empty());
        // an orderly release: no failure, but the supplies it left on
        let rows = start_rows(None, Some("the stop sequence was requested; the supplies stay on".into()), Vec::new());
        assert!(matches!(&rows[..], [Row::Head(_), Row::Note(n, c)]
            if n == "released: the stop sequence was requested; the supplies stay on" && *c == AMBER));
        // a start that handed the board over with a warning of its margin report
        let rows = start_rows(None, None, vec!["WARNING: ADC 1 data line(s) 7 (8 taps)".into()]);
        assert!(matches!(&rows[..], [Row::Head(_), Row::Note(n, c)] if n.starts_with("WARNING: ADC 1") && *c == AMBER));
        // the DHO800/DHO900 have no such start
        #[cfg(oos_board = "dho")]
        assert!(board().start_failure().is_none() && board().start_release().is_none());
        #[cfg(oos_board = "dho")]
        assert!(board().start_warnings().is_empty());
    }

    #[cfg(oos_board = "dho")]
    #[test]
    fn the_profile_is_on_the_page() {
        use crate::board::profile::{Agreement, SAFE};
        let rows = profile_rows(&crate::board::dho::profile::PROFILE, &Agreement::Agrees { complete: false });
        let has = |rows: &[Row], key: &str, val: &str| {
            rows.iter().any(|r| matches!(r, Row::Kv(k, v, _) if k == key && v == val))
        };
        assert!(has(&rows, "Cores (L1d/L2)", "4 x 32K/512K, 2 big x 32K/1M"));
        assert!(has(&rows, "Worker budget", "L1d 32K, L2 share 128K"));
        assert!(has(&rows, "Line, vector", "64 B, 16 B"));
        assert!(has(&rows, "Kernel's view", "cores agree, no cache sizes"));
        assert!(has(&rows, "Service terms", "0 of 5 measured"));
        // a family without a profile: its cores and the L2 share are not known
        let rows = profile_rows(&SAFE, &Agreement::Unread);
        assert!(has(&rows, "Cores (L1d/L2)", "? x 32K/256K"));
        assert!(has(&rows, "Worker budget", "L1d 32K, L2 share ?"));
    }

    /// Every value the profile block can show fits its cell at every text size, with the font the page picks.
    #[cfg(oos_board = "dho")]
    #[test]
    fn every_profile_value_fits_its_cell() {
        use crate::board::profile::{Agreement, Mismatch, SAFE};
        let seen = [
            Agreement::Agrees { complete: true },
            Agreement::Agrees { complete: false },
            Agreement::Unread,
            Agreement::Differs(Mismatch::Kinds { seen: 12, profile: 2 }),
            Agreement::Differs(Mismatch::Cores { capacity: 1024, seen: 16, profile: 4 }),
            Agreement::Differs(Mismatch::Caches { capacity: 1024 }),
            Agreement::Differs(Mismatch::Line { seen: 128, profile: 64 }),
        ];
        let mut ui = crate::ui::testkit::demo_ui();
        for size in crate::model::TEXT_SIZES {
            ui.m.text_size = size;
            let f = ui.fonts();
            for p in [&crate::board::dho::profile::PROFILE, &SAFE] {
                for a in &seen {
                    // the column as the page shows it, with this block in it
                    let mut col = sysinfo_temps(None);
                    let block = profile_rows(p, a);
                    col.extend(block.iter().map(|r| match r {
                        Row::Head(t) => Row::Head(t.clone()),
                        Row::Kv(k, v, c) => Row::Kv(k.clone(), v.clone(), *c),
                        Row::Note(t, c) => Row::Note(t.clone(), *c),
                    }));
                    let (cw, kw) = ui.sysinfo_room(&col);
                    for r in &block {
                        if let Row::Kv(k, v, _) = r {
                            let font = if size == TextSize::Normal {
                                &f.m
                            } else {
                                super::super::fit_font(&[&f.m, &f.s, &crate::font::Fonts::get(0).m], cw - kw, v)
                            };
                            assert!(
                                font.width(v) <= cw - kw,
                                "{:?}: {} = {} is {} px, room {}",
                                size,
                                k,
                                v,
                                font.width(v),
                                cw - kw
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_card_rows_say_timing_clock_and_max() {
        use oos_hal::bootcard::{Report, Source, Timing};
        let val = |rows: &[Row; 2], i: usize| match &rows[i] {
            Row::Kv(_, v, c) => (v.clone(), *c),
            _ => unreachable!(),
        };
        let ios = Report {
            timing: Some(Timing::Sdr104),
            clock: Some(148_500_000),
            max: Some(Timing::Sdr104),
            source: Source::Ios,
        };
        assert_eq!(val(&card_rows(&ios), 0), ("SDR104 148.5 MHz".to_string(), TEXT));
        // HS below a UHS-I maximum is the timing meant, no fallback; DS is one
        let log = Report { timing: Some(Timing::Hs), clock: None, source: Source::Log, ..ios };
        assert_eq!(val(&card_rows(&log), 0), ("HS (kernel log)".to_string(), TEXT));
        let ds = Report { timing: Some(Timing::Ds), ..log };
        assert_eq!(val(&card_rows(&ds), 0), ("DS (kernel log)".to_string(), AMBER));
        let rows = card_rows(&Report::UNKNOWN);
        assert_eq!((val(&rows, 0), val(&rows, 1).0), (("-".to_string(), DIM), "-".to_string()));
        // no timing: each reason its own text
        let why = |source| val(&card_rows(&Report { source, max: Some(Timing::Hs), ..Report::UNKNOWN }), 0);
        assert_eq!(why(Source::Off), ("card off (ios)".to_string(), DIM));
        assert_eq!(why(Source::Removed), ("removed (kernel log)".to_string(), DIM));
        assert_eq!(why(Source::Conflict), ("log above max".to_string(), AMBER));
        assert_eq!(why(Source::Pending), ("reading log".to_string(), DIM));
        assert_eq!(why(Source::Ios), ("unknown (ios)".to_string(), DIM));
        // the card being identified (400 kHz): no timing, not amber
        let identifying = Report { clock: Some(400_000), source: Source::Pending, ..ios };
        let identifying = Report { timing: None, ..identifying };
        assert_eq!(val(&card_rows(&identifying), 0), ("identifying card".to_string(), DIM));
    }

    /// The columns as a unit shows them at their longest: with the rows a computer lacks or has otherwise (the
    /// unit's two thermal zones, the FPGA's temperature and voltage, the load and the clocks, the image's unit
    /// defaults, the pipeline's frame counts, an ADC clock waiting for a power cycle) and the longest card text. Not
    /// the notes of experimental limits and warnings, which have no bound.
    fn unit_columns(ui: &Ui) -> [Vec<Row>; 3] {
        let [mut a, _, mut d] = ui.sysinfo_rows();
        let mut b = sysinfo_temps(Some((0, Some((60.0, 1.0)))));
        let fpga = b.iter().position(|r| matches!(r, Row::Kv(k, ..) if k == "FPGA die")).unwrap();
        b.splice(1..fpga, [kv("SoC (CPU)", "45.0 \u{b0}C"), kv("SoC (GPU)", "44.4 \u{b0}C")]);
        let ensure = |col: &mut Vec<Row>, after: &str, rows: Vec<Row>| {
            let has = |k: &str| col.iter().any(|r| matches!(r, Row::Kv(x, ..) | Row::Head(x) if x == k));
            if rows.iter().all(|r| matches!(r, Row::Kv(k, ..) if !has(k))) {
                let at = col.iter().position(|r| matches!(r, Row::Kv(k, ..) | Row::Head(k) if k == after)).unwrap();
                col.splice(at + 1..at + 1, rows);
            }
        };
        ensure(&mut a, "Identified", vec![kv("Unit defaults", "la, gen")]);
        ensure(&mut b, "Load", vec![kv("CPU load", "1.23  1.05  0.98"), kv("CPU clock", "A53 1.42 GHz  A72 1.8 GHz")]);
        ensure(
            &mut d,
            "Waveforms",
            vec![kv("Frames used", "1.23 M of 1.25 M (12.3 k dropped)"), kv("Frames in statistics", "1.2 M of 1.23 M")],
        );
        ensure(&mut d, "ADC clock", vec![kvc("after power off and on", "1.5 GHz", AMBER)]);
        [a, b, d]
    }

    /// Every column of System info, as a unit shows it at its longest, ends above the page's clip at every text
    /// size; the normal size keeps its own line height.
    // Break it catches: rows added to a column (the card's two) that push its last rows below the page at Larger,
    // the line height closed up at the normal size
    #[test]
    fn every_column_fits_the_page() {
        let mut ui = crate::ui::testkit::demo_ui();
        for size in crate::model::TEXT_SIZES {
            ui.m.text_size = size;
            for (i, col) in unit_columns(&ui).iter().enumerate() {
                let (kvs, other, room) = ui.sysinfo_extent(col);
                let kv_h = ui.sysinfo_kv_h(col);
                assert!(
                    other + kvs * kv_h <= room,
                    "{size:?}, column {}: {} px, room {room}",
                    i + 1,
                    other + kvs * kv_h
                );
                assert!(
                    kv_h >= crate::font::Fonts::get(0).m.size + 5,
                    "{size:?}, column {}: lines of {kv_h} px",
                    i + 1
                );
                if size == TextSize::Normal {
                    assert_eq!(kv_h, ui.fonts().m.size + 5, "column {}", i + 1);
                }
            }
        }
    }

    /// Every text the card rows can show fits its cell at every text size, with the font the page picks.
    #[test]
    fn every_card_text_fits_its_cell() {
        use oos_hal::bootcard::{Report, Source, Timing};
        let mut ui = crate::ui::testkit::demo_ui();
        let [col, ..] = unit_columns(&ui);
        let reports = [
            Report {
                timing: Some(Timing::Sdr104),
                clock: Some(148_500_000),
                max: Some(Timing::Sdr104),
                source: Source::Ios,
            },
            Report { timing: Some(Timing::Sdr104), max: Some(Timing::Sdr104), source: Source::Log, ..Report::UNKNOWN },
            Report { clock: Some(400_000), source: Source::Pending, ..Report::UNKNOWN },
            Report { source: Source::Removed, ..Report::UNKNOWN },
            Report { source: Source::Conflict, ..Report::UNKNOWN },
            Report { source: Source::Pending, ..Report::UNKNOWN },
            Report { source: Source::Off, ..Report::UNKNOWN },
            Report { source: Source::Ios, ..Report::UNKNOWN },
        ];
        for size in crate::model::TEXT_SIZES {
            ui.m.text_size = size;
            let f = ui.fonts();
            let (cw, kw) = ui.sysinfo_room(&col);
            for row in reports.iter().flat_map(card_rows).chain(asked_rows()) {
                let Row::Kv(k, v, _) = row else { unreachable!() };
                let font = if size == TextSize::Normal {
                    &f.m
                } else {
                    super::super::fit_font(&[&f.m, &f.s, &crate::font::Fonts::get(0).m], cw - kw, &v)
                };
                assert!(font.width(&v) <= cw - kw, "{size:?}: {k} = {v} is {} px, room {}", font.width(&v), cw - kw);
                assert!(f.s.width(&k) <= kw, "{size:?}: the key {k}");
            }
        }
    }

    fn asked_rows() -> Vec<Row> {
        use oos_hal::cardmode::{Found, Phase, Receipt, Setting};
        let r = |build: &str, attempt| {
            Found::Valid(Receipt {
                build: build.into(),
                sha256: [0; 32],
                attempt,
                phase: Phase::Failed,
                event: "".into(),
            })
        };
        let run = Some("b2");
        vec![
            card_asked_row(Setting::Hs, false, &r("b2", 2), run),
            card_asked_row(Setting::Sdr104, true, &r("b2", 1), run),
            card_asked_row(Setting::Sdr104, true, &Found::Absent, run),
            card_asked_row(Setting::Sdr104, false, &r("b2", 2), run),
            card_asked_row(Setting::Sdr104, false, &r("b1", 2), run),
            card_asked_row(Setting::Sdr104, false, &r("b2", 1), run),
            card_asked_row(Setting::Sdr104, false, &Found::Unusable, None),
        ]
    }

    // Break it catches: a trial shown for a start at high speed, the used-up attempts of another build shown as this
    // one's, a cap not marked
    #[test]
    fn the_asked_row_says_what_the_start_made_of_the_setting() {
        let got: Vec<(String, Rgb)> = asked_rows()
            .into_iter()
            .map(|row| match row {
                Row::Kv(_, v, c) => (v, c),
                _ => unreachable!(),
            })
            .collect();
        let want = [
            ("HS", TEXT),
            ("SDR104 trial 1", TEXT),
            ("SDR104 trial", TEXT),
            ("SDR104: HS (2 failed)", AMBER),
            ("SDR104: HS", DIM),
            ("SDR104: HS", DIM),
            ("SDR104: HS", DIM),
        ];
        assert_eq!(got, want.map(|(v, c)| (v.to_string(), c)));
    }

    #[test]
    fn trimmed_values() {
        assert_eq!(si_trimmed(312.5e6, "Sa/s", 5), "312.5 MSa/s");
        assert_eq!(si_trimmed(1.25e9, "Hz", 5), "1.25 GHz");
        assert_eq!(si_trimmed(156.25e6, "Hz", 5), "156.25 MHz");
        assert_eq!(si_trimmed(125e6, "pts", 5), "125 Mpts");
    }
}
