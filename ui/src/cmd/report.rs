// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The problem report of the running scope (ADR 0120, docs/report.md): its sections from the screen's state, the
//! answers of `:SYSTem:STATe?` and `:SYSTem:PIPeline:COUNt?`/`STAGes?`/`PICTures?`, and the files of the system below
//! `root`. Every line goes through the redaction of `crate::report` (oos-system), with the private words of this
//! unit (`Ui::private_words`); nothing here writes or sends.

use crate::board::{board, Board};
use crate::report::{self, Redact, Report};
use crate::ui::Ui;
use std::path::Path;

/// The setup keys that say how the scope acquires and shows, for the section State.
const MODE_KEYS: [&str; 14] = [
    "acq",
    "mdepth",
    "auto_depth",
    "avg_count",
    "tdiv",
    "trig_mode",
    "trig_type",
    "segments",
    "view",
    "views",
    "persist",
    "color_grade",
    "windows",
    "hdmi",
];

/// The note of a report whose screenshot is left out because the screen shows what identifies the unit.
pub const NO_PICTURE_IDENTITY: &str = "screenshot omitted: the page shows device identity";

/// How long a report gathered for a remote request is taken again (`recent`).
const REUSE: std::time::Duration = std::time::Duration::from_secs(1);

/// The report of `ui` without a picture, for the remote requests (`GET /report.tar`, `:SYSTem:REPort?`): the one
/// gathered last when that was less than a second before `now`, else a new one. Gathering reads and redacts files in
/// the frame loop; a client asking again and again costs it one gather a second at most. Nothing in it depends on
/// what the screen shows: each request decides about its picture itself.
pub fn recent(ui: &mut Ui, now: std::time::Instant) -> Report {
    if let Some((_, r)) = ui.reports.last.as_ref().filter(|(t, _)| now.saturating_duration_since(*t) < REUSE) {
        return r.clone();
    }
    let r = gather(ui, None, Path::new("/"));
    ui.reports.last = Some((now, r.clone()));
    r
}

/// The names of the settings, which a log line may quote: the keys of the setup, of `system.conf` as written and as
/// the defaults have it.
fn setting_names(setup: &str, conf: Option<&str>, ui: &Ui) -> Vec<String> {
    let defaults = crate::sysconf::SysConf::parse("").0.text();
    [setup, conf.unwrap_or(""), &ui.sys.text(), &defaults]
        .iter()
        .flat_map(|t| t.lines())
        .filter_map(|l| l.split_once('=').map(|(k, _)| k.trim().trim_start_matches(['#', ' ']).to_string()))
        .filter(|k| !k.is_empty() && !k.contains(char::is_whitespace))
        .collect()
}

/// The report of `ui` now, with the screenshot `png`; the system's files are read below `root` (`/` on the unit).
pub fn gather(ui: &Ui, png: Option<Vec<u8>>, root: &Path) -> Report {
    let p = oos_hal::model::platform();
    let setup = crate::store::setup_text(&ui.m);
    let conf = ui.sys_path.as_deref().and_then(|p| std::fs::read_to_string(p).ok());
    let redact = Redact::new(ui.private_words()).settings(setting_names(&setup, conf.as_deref(), ui));
    let mut r = Report::new(redact, env!("CARGO_PKG_VERSION"), crate::clock::unix_now() as i64);
    r.add(
        "software",
        "Software",
        report::software_lines(root, env!("CARGO_PKG_VERSION"), crate::system::running_build()),
    );
    let fpga = match ui.src.hw_board() {
        Some((0, _)) => "not reached".to_string(),
        Some((v, _)) if v == board().fpga_version() => format!("{:#010x}", v),
        Some((v, _)) => format!("{:#010x} (expected {:#010x})", v, board().fpga_version()),
        None => "-".into(),
    };
    r.add(
        "unit",
        "Unit",
        [
            format!("family {}", oos_hal::target::ACTIVE.family_name),
            format!(
                "model Rigol {} ({} series, {} MHz, {} channels)",
                p.caps.name, p.caps.series, p.caps.rated_bw_mhz, p.caps.channels
            ),
            format!("identified {:?}{}", p.source, if p.experimental() { ", experimental limits" } else { "" }),
            format!("fpga image {}", fpga),
        ],
    );
    let mut sys = report::system_lines(root);
    if let Ok((free, total)) = crate::system::fs_stats(&root.join("oos").to_string_lossy()) {
        sys.push(format!("/oos free {} of {} kB", free / 1024, total / 1024));
    }
    r.add("system", "System", sys);
    let (rate, depth) = ui.shown_rate_depth();
    let mut state = vec![
        format!("source {} run {:?} status {:?}", ui.src.name(), ui.m.run, ui.m.status),
        format!("channels on {}, sample rate {:.4e} Sa/s, record {} pts", ui.m.n_on(), rate, depth),
        format!(
            "waveforms/s {:.0}, screen {:.1} fps, graphics {}",
            ui.counts.wfm_rate,
            ui.counts.fps,
            if ui.sys.gpu { "gpu" } else { "cpu" }
        ),
    ];
    let mode: Vec<&str> =
        setup.lines().filter(|l| MODE_KEYS.contains(&l.split('=').next().unwrap_or("").trim())).collect();
    state.push(format!("mode {}", mode.join(", ")));
    state.push(format!("state {}", super::stat_text(ui).trim()));
    r.add("state", "State", state);
    let counts = crate::board::pipe::counters().answer(|| ui.src.hw_queued(), ui.held_candidate());
    let pipe = [format!("count {}", counts), format!("stages {}", crate::stages::answer())];
    r.add("pipeline", "Pipeline", pipe.into_iter().chain([format!("pictures {}", crate::stages::pictures().answer())]));
    r.add_conf("settings", "System settings", conf.as_deref().unwrap_or("(no system.conf)"));
    r.add_conf("setup", "Setup", &setup);
    // the log's end; the lines of `acq.cadence_log` (one a second) from a longer stretch, when it is on
    let log = report::read_tail(&root.join(report::UI_LOG), 256 << 10).unwrap_or_default();
    r.add("log", "Log", report::last_lines(&log, report::LOG_LINES));
    let cadence: Vec<&str> = log.lines().filter(|l| l.contains("hw: cadence:")).collect();
    if !cadence.is_empty() {
        r.add("cadence", "Cadence log", &cadence[cadence.len().saturating_sub(60)..]);
    }
    r.add("crash", "Crash archive", report::crash_lines(root));
    // a picture is not redacted line by line: none while a page or a dialog shows what identifies the unit
    match png {
        Some(_) if ui.screen_shows_identity() => r.note(NO_PICTURE_IDENTITY),
        Some(png) => r.png(png),
        None => {}
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A report of the demo with hostile files: addresses, names, the SSH password and keys in the log, the settings
    /// and a crash archive; none of it is left, and every section is there.
    #[test]
    fn the_report_of_the_demo_holds_nothing_private() {
        let root = oos_system::testkit::Scratch::new("cmd-report");
        let put = |p: &str, t: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        let mut ui = crate::ui::testkit::demo_ui();
        ui.step(0.033);
        ui.net.addr = "198.51.100.23".into();
        ui.sys.net_name = "lab-scope-3".into();
        put("ssh/password", "abcd-efgh-jkmn-pqrs\n");
        ui.set_ssh_dir(root.join("ssh"));
        put(
            "tmp/oos-ui.log",
            "oos-ui: address 198.51.100.23 on eth0\nudhcpc: lease of 198.51.100.23 from 198.51.100.1\n\
             oos-ui: mdns lab-scope-3.local\nssh: password abcd-efgh-jkmn-pqrs\n\
             oos-ui hw: cadence: 30 held reads\nset ch1.vdiv = 0.5\n\
             wlan: joined 'Home Office Net' bssid aa:bb:cc:01:02:03\n",
        );
        put(
            "oos/system.conf",
            "net.name = lab-scope-3\nnet.allow = 198.51.100.0/24\nwlan.psk = hunter22hunter22\ngraphics = gpu\n",
        );
        ui.sys_path = Some(root.join("oos/system.conf"));
        put("oos/crash/1-20261201-abcd/dmesg-ramoops-0", "Panic: at 198.51.100.9 on QXZ7Q000000012\n");
        let r = gather(&ui, Some(vec![1, 2, 3]), &root);
        let keys: Vec<&str> = r.sections().iter().map(|s| s.key).collect();
        let want = ["software", "unit", "system", "state", "pipeline", "settings", "setup", "log", "cadence", "crash"];
        assert_eq!(keys, want);
        let (json, text) = (r.json(), r.text());
        for bad in ["198.51.100", "lab-scope-3", "abcd-efgh", "hunter22", "aa:bb:cc:01:02:03", "QXZ7Q000000012"] {
            assert!(!json.contains(bad) && !text.contains(bad), "{} in the report:\n{}", bad, text);
        }
        // the names of the settings that `gather` hands the redaction stay in the log
        assert!(text.contains("set ch1.vdiv = 0.5"), "{}", text);
        assert!(text.contains("graphics = gpu") && text.contains("net.name = <removed>"), "{}", text);
        assert!(
            text.contains("oos-ui: address <removed> on eth0\nudhcpc: lease of <removed> from x.x.x.x")
                && text.contains("hw: cadence: 30 held reads")
        );
        assert!(text.contains("Panic: at x.x.x.x on <removed>") && text.contains("state fps "), "{}", text);
        assert!(r.preview().last().is_some_and(|p| p == &("Screenshot".to_string(), 3)));
        // the network page shows the address: no screenshot then
        crate::cmd::run(&mut ui, "menu System");
        crate::cmd::run(&mut ui, "do Network");
        let r = gather(&ui, Some(vec![1, 2, 3]), &root);
        assert!(r.preview().iter().all(|p| p.0 != "Screenshot"));
        assert!(r.text().contains("screenshot omitted: the page shows device identity"));
    }

    /// `recent` takes the report gathered less than a second before, for any state of the screen, and gathers anew
    /// after it; what it gathers has no picture and no note about one.
    #[test]
    fn a_remote_report_is_gathered_at_most_once_a_second() {
        let mut ui = crate::ui::testkit::demo_ui();
        let t0 = std::time::Instant::now();
        let mut old = Report::new(Default::default(), "0.2.3", 0);
        old.add("log", "Log", ["first"]);
        ui.reports.last = Some((t0, old));
        let first = |r: &Report| r.sections()[0].lines[0] == "first";
        assert!(first(&recent(&mut ui, t0 + std::time::Duration::from_millis(999))));
        crate::cmd::run(&mut ui, "menu System");
        crate::cmd::run(&mut ui, "do Network");
        assert!(first(&recent(&mut ui, t0 + std::time::Duration::from_millis(999))), "the screen does not count");
        let r = recent(&mut ui, t0 + REUSE);
        assert!(!first(&r) && r.sections()[0].key == "software", "gathered anew after a second");
        assert!(r.preview().iter().all(|p| p.0 != "Screenshot") && !r.text().contains("screenshot omitted"));
        assert!(ui.reports.last.as_ref().is_some_and(|(t, l)| *t == t0 + REUSE && l.sections()[0].key == "software"));
    }

    /// A log line that quotes a setting keeps its name (`ch1.vdiv`, `net.allow`), while a name on a network goes.
    #[test]
    fn the_names_of_the_settings_stay_in_the_log() {
        let ui = crate::ui::testkit::demo_ui();
        let setup = crate::store::setup_text(&ui.m);
        let names = setting_names(&setup, Some("net.allow = 198.51.100.0/24\nacq.cadence_log = on\n"), &ui);
        for k in ["ch1.vdiv", "net.allow", "net.show_addr", "ssh.password", "remote.web", "acq.cadence_log", "tz"] {
            assert!(names.iter().any(|n| n == k), "{} missing", k);
        }
        let r = Redact::new(Vec::new()).settings(names.clone());
        for k in names.iter().filter(|k| k.contains('.')) {
            assert_eq!(r.line(&format!("set {} = 1", k)), format!("set {} = 1", k));
        }
        assert_eq!(r.line("ntp from time.home.lan"), "ntp from <removed>");
    }
}
