// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `:SYSTem`: the error queue (`ERRor?`), `STATe?`, `REPort?` (the problem report's JSON), `CARD?` (the boot card's
//! bus timing), `GRAPhics`, `PIPeline` (kept for scripts: Batch is the only draw path), `PIPeline:STAGes?` (the stage
//! clocks), `PIPeline:COUNt?` (the frame counters) and `PIPeline:PICTures?` (the pictures of the steps), `AOUTput`,
//! `LOG`, `SET` and `GET`, and the fork's `:SYSTem:DEBug:...` nodes with the raw state of the FPGA units and the error
//! budget of the ADC cores. A new command goes into `system_cmd` here (a debug node into `system_debug_cmd`), with its
//! line in docs/scpi.md and its query in ui/tests/scpi.txt (AGENTS.md).

use super::{kw, parse_bool, t, Scpi};
use crate::board::{board, Board};
use crate::model::*;
use crate::ui::Ui;

impl Scpi {
    /// The file reader accepts channel numbers such as 01. Check the key the writer
    /// emits for the candidate before changing the MHO screen or arming a Single.
    fn set_setup_key(&mut self, ui: &mut Ui, arg: &str) {
        let single = |m: &Model| m.trig_mode == TrigMode::Single && m.run == RunState::Run;
        let entered = !single(&ui.m);
        let own = ui.own_scale_editor();
        #[cfg(oos_board = "mho")]
        let mut candidate = ui.m.clone();
        #[cfg(oos_board = "mho")]
        let target = &mut candidate;
        #[cfg(not(oos_board = "mho"))]
        let target = &mut ui.m;
        let r = arg
            .split_once('=')
            .ok_or("no '='".to_string())
            .and_then(|(k, v)| crate::ui::requests::set_live(target, k.trim(), v.trim(), own.then_some(&ui.requests)));
        // Optional keys can disappear on a write of the default.
        let k = arg.split('=').next().unwrap_or("").trim();
        let optional = ["vfine", "unit", "bias", "skew", "label", "tfine"].iter().any(|s| k.ends_with(s))
            || k.starts_with("math_expr")
            || k == "cat";
        let known =
            optional || crate::store::setup_text(target).lines().any(|l| l.split('=').next().unwrap_or("").trim() == k);
        if let Err(e) = r {
            self.push_err(format!("-224,\"Illegal parameter value\" {}", e));
        } else if known || cfg!(oos_board = "dho") {
            #[cfg(oos_board = "mho")]
            {
                if own {
                    if let Some(crate::ui::requests::Field::Fine(c)) = crate::ui::requests::Field::key(k) {
                        let ch = &mut candidate.ch[c];
                        ch.vfine = crate::board::mho::setup_factor(ch.vscale, ch.vfine);
                    }
                }
                for ch in &mut candidate.ch {
                    if ch.coupling == Coupling::Dc50 {
                        ch.coupling = Coupling::Dc;
                        ui.dc50_notice();
                    }
                }
                ui.m = candidate;
            }
            if known {
                ui.wrote(crate::ui::requests::Field::key(k));
            }
            if entered && single(&ui.m) {
                ui.scpi_arm_operation();
                ui.settings_changed_after_single();
            } else {
                ui.mark_changed();
            }
        }
        if !known {
            self.push_err(format!("-224,\"Illegal parameter value\" unknown key {}", k));
        }
    }

    /// `:SYSTem` (`nodes` with the root).
    pub(super) fn system_cmd(
        &mut self,
        ui: &mut Ui,
        nodes: &[&str],
        query: bool,
        arg: &str,
        cmd: &str,
    ) -> Option<Vec<u8>> {
        if nodes.len() >= 3 && kw(nodes[1], "DEBug") {
            return self.system_debug_cmd(ui, nodes, query, arg, cmd);
        }
        // the stage clocks of the pipeline with their tails (ADR 0088), experimental
        if nodes.len() == 3 && kw(nodes[1], "PIPeline") && kw(nodes[2], "STAGes") && query {
            return t(&crate::stages::answer());
        }
        // what the pictures of the steps show, and the latency of the drawn batches (ADR 0088), experimental
        if nodes.len() == 3 && kw(nodes[1], "PIPeline") && kw(nodes[2], "PICTures") && query {
            return t(&crate::stages::pictures().answer());
        }
        // the frame counters of the pipeline, the dropped ones by cause (ADR 0088), experimental
        if nodes.len() == 3 && kw(nodes[1], "PIPeline") && kw(nodes[2], "COUNt") && query {
            // acquired first, the places in flight next, used and dropped last (`Counters::in_flight`)
            return t(&crate::board::pipe::counters().answer(|| ui.src.hw_queued(), ui.held_candidate()));
        }
        // test access: any key of a setup file on the live settings (`:SYST:SET ch1.bw = 20M`), its value, the state
        if nodes.len() == 2 {
            if kw(nodes[1], "SET") && !query {
                #[cfg(oos_board = "mho")]
                if let Some((key, value)) = arg.split_once('=') {
                    if key.trim() == "holdoff" && ui.own_holdoff_active() {
                        self.own_holdoff_cmd(ui, value.trim());
                        return None;
                    }
                }
                self.set_setup_key(ui, arg);
                return None;
            }
            if kw(nodes[1], "HELD") && query {
                return t(&ui.held_reply());
            }
            if kw(nodes[1], "GET") && query {
                let text = ui.setup_text();
                let v = text.lines().find_map(|l| {
                    l.split_once('=').filter(|(k, _)| k.trim() == arg.trim()).map(|x| x.1.trim().to_string())
                });
                return t(&v.unwrap_or_default());
            }
            if kw(nodes[1], "STATe") && query {
                return t(crate::cmd::stat_text(ui).trim());
            }
            // OOS's own: the problem report's report.json (ADR 0120, docs/report.md), redacted, without the
            // screenshot, as a definite-length block; gathered at most once a second, the web's `/report.tar` alike
            if kw(nodes[1], "REPort") && query {
                let r = crate::cmd::report::recent(ui, std::time::Instant::now());
                return Some(super::block(r.json().as_bytes()));
            }
            // the boot card's bus timing, its clock and the device tree's maximum (docs/boot.md), OOS's own
            if kw(nodes[1], "CARD") && query {
                return t(&crate::bootcard::report().answer());
            }
            // the draw path of earlier versions (ADR 0059): Batch is the only one. A released command, kept so a
            // script that sets or asks it goes on: the query answers BATC, BATCh is taken and changes nothing, the
            // removed FRAMes (or STANdard) is refused
            if kw(nodes[1], "PIPeline") {
                if query {
                    return t("BATC");
                }
                if !arg.trim().to_ascii_uppercase().starts_with("BATC") {
                    self.push_err(format!("-224,\"Illegal parameter value\" {}", arg));
                }
                return None;
            }
            // System > Graphics: CPU or GPU (whether the GPU really draws: the `gpu` part of :SYSTem:STATe?)
            if kw(nodes[1], "GRAPhics") {
                if query {
                    return t(if ui.sys.gpu { "GPU" } else { "CPU" });
                }
                match arg.trim().to_ascii_uppercase().as_str() {
                    "GPU" => ui.graphics_set(true),
                    "CPU" => ui.graphics_set(false),
                    _ => self.push_err(format!("-224,\"Illegal parameter value\" {}", arg)),
                }
                return None;
            }
            // rear AUX OUT, stock names TOUT and PFAil; OFF is OOS's (constant low)
            if kw(nodes[1], "AOUTput") {
                if query {
                    return t(match ui.m.aux_out {
                        AuxOut::TrigOut => "TOUT",
                        AuxOut::Off => "OFF",
                        AuxOut::PassFail => "PFA",
                    });
                }
                let want = match arg.trim().to_ascii_uppercase().as_str() {
                    "TOUT" => Some(AuxOut::TrigOut),
                    "OFF" => Some(AuxOut::Off),
                    "PFA" | "PFAIL" => Some(AuxOut::PassFail),
                    _ => None,
                };
                match want.filter(|a| a.offered(board().mask_hw() || board().zone_hw())) {
                    Some(a) => {
                        ui.m.aux_out = a;
                        ui.mark_changed();
                    }
                    None => self.err.push(format!("-224,\"Illegal parameter value\" {}", arg)),
                }
                return None;
            }
            if kw(nodes[1], "LOG") && !query {
                match parse_bool(arg) {
                    Some(on) => ui.log_set(on),
                    None => self.push_err(format!("-224,\"Illegal parameter value\" {}", arg)),
                }
                return None;
            }
        }
        if nodes.len() == 2 && kw(nodes[1], "ERRor") && query {
            return t(&if self.err.is_empty() { "0,\"No error\"".to_string() } else { self.err.remove(0) });
        }
        self.push_err(format!("-113,\"Undefined header\" {}", cmd));
        None
    }

    /// `:SYSTem:DEBug:...` of the fork, the raw state of the FPGA units next to the software (`nodes` with the root).
    fn system_debug_cmd(&mut self, ui: &mut Ui, nodes: &[&str], query: bool, arg: &str, cmd: &str) -> Option<Vec<u8>> {
        // fork: the TPU UART receiver's words for the current settings (docs/fork/hwuart.md)
        if nodes.len() == 3 && (kw(nodes[2], "UART") || kw(nodes[2], "SERial")) && query {
            return t(&board().uart_debug(&ui.m));
        }
        // fork: the zone unit's raw status and counter next to the software filter (docs/fork/hwzone.md)
        if nodes.len() == 3 && kw(nodes[2], "ZONE") && query {
            return t(&ui.zone_debug_text());
        }
        // fork: the comparator mapping of the mask test and zone trigger, and the per-column view (docs/fork/hwmask.md)
        if nodes.len() == 4 && kw(nodes[2], "MASK") && kw(nodes[3], "MAP") {
            match board().mask_map(if query { None } else { Some(arg.trim()) }) {
                Ok(s) if query => return t(&s),
                Ok(_) => ui.mark_changed(),
                Err(e) => self.err.push(format!("-224,\"Illegal parameter value\" {}", e)),
            }
            return None;
        }
        if nodes.len() == 4 && kw(nodes[2], "MASK") && kw(nodes[3], "COLumns") && query {
            let mut it = arg.split(',').map(|x| x.trim().parse::<usize>());
            let (a, b) = match (it.next(), it.next()) {
                (Some(Ok(a)), Some(Ok(b))) => (a.min(b), a.max(b)),
                (Some(Ok(a)), None) => (a, a),
                _ => (0, 9),
            };
            return t(&ui.mask_columns_text(a, b));
        }
        // fork: the mask unit's raw counters and slot next to the software test (docs/fork/hwmask.md)
        if nodes.len() == 3 && kw(nodes[2], "MASK") && query {
            return t(&ui.mask_debug_text());
        }
        // fork: the DVM block's raw registers next to the software DVM (docs/fork/dvm.md)
        if nodes.len() == 3 && kw(nodes[2], "DVM") && query {
            return t(&ui.dvm_debug_text());
        }
        // fork, unit debug: force the DVM block's lane with one channel (each lane = one pair of ADC cores)
        if nodes.len() == 4 && kw(nodes[2], "DVM") && kw(nodes[3], "LANE") {
            if query {
                return t(&ui.dvm_lane_text());
            }
            match arg.trim().to_ascii_uppercase().as_str() {
                "AUTO" => ui.dvm_lane_set(None),
                a => match a.parse::<u32>() {
                    Ok(l) if l < 4 => ui.dvm_lane_set(Some(l)),
                    _ => self.err.push(format!("-224,\"Illegal parameter value\" {}", arg)),
                },
            }
            return None;
        }
        // fork, unit debug: the error budget of the interleaved ADC cores on a channel's deep record (issue #335)
        if nodes.len() == 3 && kw(nodes[2], "CORes") && query {
            return t(&cores_budget_text(ui, arg));
        }
        self.push_err(format!("-113,\"Undefined header\" {}", cmd));
        None
    }
}

/// Samples of a record `:SYSTem:DEBug:CORes?` looks at (the first ones): 4096 a core at 8 cores, enough for the fit,
/// and the analysis stays short where it runs, in the frame loop (about 10 ms on the host).
const BUDGET_POINTS: u64 = 1 << 15;

/// `:SYSTem:DEBug:CORes? [<ch>[,<cores>[,<Hz>...]]]` (fork, unit debug): `oos_dsp::interleave::budget` of channel `ch`'s
/// native record (default 1; never the screen record) for `cores` interleaved cores (default 8), with the levels of the tones at the frequencies
/// that follow. `none` when the channel has no record or the record carries no budget.
fn cores_budget_text(ui: &Ui, arg: &str) -> String {
    let mut it = arg.split(',').map(str::trim).filter(|x| !x.is_empty());
    let ch = it.next().and_then(|x| x.parse::<usize>().ok()).filter(|c| (1..=4).contains(c)).unwrap_or(1);
    let m = it.next().and_then(|x| x.parse::<usize>().ok()).filter(|m| (1..=8).contains(m)).unwrap_or(8);
    let extra: Vec<f64> = it.filter_map(|x| x.parse::<f64>().ok()).filter(|f| *f > 0.0).collect();
    let Some((v, dt)) = ui.channel_raw(ch - 1, BUDGET_POINTS as usize) else {
        return "none".into();
    };
    budget_text(&v, dt, m, &extra)
}

/// The answer of `:SYSTem:DEBug:CORes?` for record `v`.
fn budget_text(v: &[f32], dt: f64, m: usize, extra: &[f64]) -> String {
    let Some(b) = oos_dsp::interleave::budget(v, dt, m, extra) else {
        return "none".into();
    };
    let mut s = format!(
        "f={:.6e},amp={:.6e},cores={},sinad={:.1},matched={:.1},offset={:.1},gain={:.1},timing={:.1},harmonics={:.1},noise={:.1}",
        b.f, b.amp, m, b.sinad_db, b.sinad_matched_db, b.offset_dbc, b.gain_dbc, b.skew_dbc, b.harmonics_dbc, b.noise_dbc
    );
    for (f, l) in &b.extra {
        s += &format!(",extra={:.6e}:{:.1}", f, l);
    }
    for c in &b.cores {
        s += &format!(";{:.3e},{:.3e},{:.3e}", c.offset, c.gain, c.skew);
    }
    s
}

#[cfg(test)]
#[cfg(oos_board = "dho")]
mod aux_out_tests {
    use super::*;

    #[test]
    #[cfg(oos_board = "dho")]
    fn aux_out_over_scpi_and_in_the_setup() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        let mut q = |ui: &mut Ui, c: &str| crate::ui::testkit::q(&mut scpi, ui, &cv, c);
        assert_eq!(q(&mut ui, ":SYST:AOUT?"), "TOUT", "trigger out by default, as the FPGA powers up");
        q(&mut ui, ":SYSTem:AOUTput off");
        assert_eq!((q(&mut ui, ":SYSTem:AOUTput?"), ui.m.aux_out), ("OFF".to_string(), AuxOut::Off));
        assert!(crate::store::setup_text(&ui.m).contains("aux_out = Off\n"));
        q(&mut ui, ":SYST:AOUT TOUT");
        assert_eq!(ui.m.aux_out, AuxOut::TrigOut);
        q(&mut ui, ":SYST:AOUT PFAil");
        assert_eq!(ui.m.aux_out == AuxOut::PassFail, board().mask_hw() || board().zone_hw());
        q(&mut ui, ":SYST:AOUT TOUT");
        q(&mut ui, ":SYST:AOUT blink");
        assert!(q(&mut ui, ":SYST:ERR?").starts_with("-224"));
        // fork: the mask unit's debug line, off without the hardware test
        assert!(q(&mut ui, ":SYSTem:DEBug:MASK?").starts_with("off,enabled=0,active=0,blocked=0,sw_pass=0,sw_fail=0,"));
        assert!(q(&mut ui, ":SYSTem:DEBug:ZONE?").starts_with("off,enabled=0,active=0,sw_drops=0,"));
        assert_eq!(q(&mut ui, ":SYSTem:DEBug:UART?"), "off,enabled=0");
        assert_eq!(q(&mut ui, ":SYSTem:DEBug:SERial?"), "off,enabled=0");
        // the protocol trigger's settings through the dispatcher, into the setup
        q(&mut ui, ":TRIGger:RS232:WHEN DATA");
        q(&mut ui, ":TRIG:RS232:RELation OUT");
        q(&mut ui, ":TRIG:RS232:DMAX 0x7e");
        assert_eq!(
            (q(&mut ui, ":TRIGger:RS232:RELation?"), ui.m.ser.max, ui.m.trig_bus),
            ("OUT".to_string(), 0x7e, BusWhat::Data)
        );
        assert!(crate::store::setup_text(&ui.m).contains("ser.rel = Out\n"));
        q(&mut ui, ":TRIG:IIC:AWIDth 8");
        assert!(q(&mut ui, ":SYST:ERR?").starts_with("-"));
        while !q(&mut ui, ":SYST:ERR?").starts_with("0,") {}
        // the comparator mapping: set one key, read it back, put the original back
        let orig = q(&mut ui, ":SYSTem:DEBug:MASK:MAP?");
        assert!(orig.starts_with("domain="), "{}", orig);
        q(&mut ui, ":SYSTem:DEBug:MASK:MAP cols=stock");
        assert!(q(&mut ui, ":SYST:DEB:MASK:MAP?").contains("cols=stock"));
        q(&mut ui, ":SYST:DEB:MASK:MAP cols=bogus");
        assert!(q(&mut ui, ":SYST:ERR?").starts_with("-224"));
        for kv in orig.split(' ') {
            q(&mut ui, &format!(":SYST:DEB:MASK:MAP {}", kv));
        }
        assert_eq!(q(&mut ui, ":SYST:DEB:MASK:MAP?"), orig);
        assert_eq!(q(&mut ui, ":SYST:DEB:MASK:COL? 0,3"), "off");
    }
}

#[cfg(test)]
mod draw_path_tests {
    use super::*;

    // Break it catches: `:SYSTem:PIPeline` of earlier versions gone (a script that sets or asks it gets -113), taking
    // the removed frames path without an error, or leaving something in the setup
    #[test]
    fn the_old_draw_path_command_answers_batch() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        let mut q = |ui: &mut Ui, c: &str| crate::ui::testkit::q(&mut scpi, ui, &cv, c);
        let setup = crate::store::setup_text(&ui.m);
        assert_eq!(q(&mut ui, ":SYST:PIP?"), "BATC");
        for ok in [":SYSTem:PIPeline BATCh", ":SYST:PIP batc"] {
            q(&mut ui, ok);
            assert_eq!(q(&mut ui, ":SYST:ERR?"), "0,\"No error\"", "{}", ok);
        }
        for refused in [":SYST:PIP FRAMes", ":SYST:PIP STANdard", ":SYST:PIP FRAM", ":SYST:PIP BOGUS"] {
            q(&mut ui, refused);
            assert!(q(&mut ui, ":SYST:ERR?").starts_with("-224"), "{}", refused);
        }
        assert_eq!(q(&mut ui, ":SYSTem:PIPeline?"), "BATC");
        // the pictures of the steps: five counts and the latency's count and two percentiles, the records of the
        // pictures (their number, two sums, min, median, max), the steps held short, and the number and two sums of
        // those on time (the values are the frame loop's, which other tests step too)
        assert_eq!(q(&mut ui, ":SYST:PIP:PICT?").split(',').count(), 18);
        assert_eq!(crate::store::setup_text(&ui.m), setup);
        assert!(!setup.contains("draw_path"));
    }
}

#[cfg(test)]
mod cores_budget_tests {
    use super::*;

    // Break it catches: an answer whose fields a script cannot split (head, then one group per core), a record without
    // a sine answered with numbers, arguments out of range taken as they are.
    #[test]
    fn the_budget_answer_has_a_head_and_one_group_per_core() {
        let dt = 0.8e-9;
        let v: Vec<f32> = (0..16_384)
            .map(|i| ((2.0 * std::f64::consts::PI * 9.7e6 * i as f64 * dt).sin() + 0.002 * (i % 8) as f64) as f32)
            .collect();
        let a = budget_text(&v, dt, 8, &[146.55e6]);
        let (head, cores) = a.split_once(';').unwrap();
        let keys: Vec<&str> = head.split(',').map(|kv| kv.split('=').next().unwrap()).collect();
        assert_eq!(
            keys,
            ["f", "amp", "cores", "sinad", "matched", "offset", "gain", "timing", "harmonics", "noise", "extra"]
        );
        assert!(head.starts_with("f=9.7") && head.contains(",cores=8,"), "{}", head);
        assert_eq!(cores.split(';').count(), 8);
        assert!(cores.split(';').all(|g| g.split(',').count() == 3), "{}", cores);
        assert_eq!(budget_text(&[0.0; 4096], dt, 8, &[]), "none");
        // on the demo source: an answer and no error; channel 9 and 0 cores fall back to CH1 and 8 cores
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        let mut q = |ui: &mut Ui, c: &str| crate::ui::testkit::q(&mut scpi, ui, &cv, c);
        let any = q(&mut ui, ":SYSTem:DEBug:CORes?");
        assert!(any.starts_with("none") || any.starts_with("f="), "{}", any);
        assert_eq!(q(&mut ui, ":SYSTem:DEBug:CORes? 9,0"), any);
        assert_eq!(q(&mut ui, ":SYST:ERR?").split(',').next(), Some("0"));
    }
}

#[cfg(test)]
mod report_tests {
    /// `:SYSTem:REPort?` (ADR 0120): the problem report's JSON as a definite-length block, its schema and sections,
    /// without the screenshot and without the scope's address; within a second the report gathered last.
    #[test]
    fn the_report_query_answers_the_json_in_a_block() {
        let (mut scpi, mut ui, cv) = crate::ui::testkit::scpi_session();
        ui.net.addr = "198.51.100.23".into();
        let a = scpi.exec_line(&mut ui, &cv, ":SYSTem:REPort?");
        assert!(a.starts_with(b"#9"), "IEEE block");
        let n: usize = std::str::from_utf8(&a[2..11]).unwrap().parse().unwrap();
        let json = std::str::from_utf8(&a[11..11 + n]).unwrap();
        let j = crate::json::parse(json).unwrap();
        assert_eq!(j.get("schema").and_then(|s| s.str()), Some("oos-report"));
        assert!(json.contains("\"key\":\"software\"") && json.contains("\"key\":\"state\""));
        assert!(json.contains("\"files\":[]") && !json.contains("198.51.100.23"));
        let short = scpi.exec_line(&mut ui, &cv, ":SYST:REP?");
        assert!(short.starts_with(b"#9"));
        // asked again within the second: the report gathered then, not a new gather in the frame loop
        let mut marked = crate::report::Report::new(Default::default(), "0.2.3", 0);
        marked.add("log", "Log", ["gathered before"]);
        ui.reports.last = Some((std::time::Instant::now(), marked));
        let again = scpi.exec_line(&mut ui, &cv, ":SYST:REP?");
        assert!(String::from_utf8_lossy(&again).contains("gathered before"));
        assert_eq!(crate::ui::testkit::q(&mut scpi, &mut ui, &cv, ":SYST:ERR?"), "0,\"No error\"");
    }
}
