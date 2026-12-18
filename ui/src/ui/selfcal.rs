// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Self-calibration page (System > Self-cal): channels, AFE zero on/off, start (pressed twice: disconnect all inputs
//! first), cancel, progress and result. The work runs in the acquisition thread of the board (`board/dho/hw.rs`); the
//! results go to OOS's own files in /oos/cal, never to /rigol/data.

use super::menu_text::on_off;
use super::*;
use crate::words::kw;

/// Minutes the scope should run before a calibration.
const WARM_UP_MIN: f64 = 30.0;

/// UI state of the page.
#[derive(Default)]
pub struct State {
    /// 0 = all channels of the model, 1..n = CHn (n = `n_ch()`)
    pub ch: usize,
    pub zero: bool,
    /// ADC core gain/offset calibration first (all inputs of the set disconnected)
    pub adc: bool,
    /// Start was pressed once at this UI time (the second press within 10 s starts)
    pub armed: Option<f64>,
    pub last: Option<String>,
    /// a run was admitted and its result not yet taken (`cal_owned`)
    pub busy: bool,
}

/// Why a remote start of the self-calibration started nothing.
#[derive(Debug, PartialEq)]
pub enum CalRefusal {
    /// the board's acquisition does not run it (`Board::selfcal`)
    NotOffered,
    /// an argument the start does not take, with what it takes
    Argument(String),
}

impl std::fmt::Display for CalRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotOffered => write!(f, "no self-calibration on the {}", oos_hal::model::platform().caps.name),
            Self::Argument(e) => f.write_str(e),
        }
    }
}

/// Whether the Utility menu offers `item`: the Self-cal page only on a board whose acquisition runs it
/// (`Board::selfcal`).
pub(super) fn offered(item: &Item) -> bool {
    *item != Item::Open(MenuId::SelfCal) || crate::board::Board::selfcal(crate::board::board())
}

impl Ui {
    fn cal_shared(&self) -> Option<crate::board::HwShared> {
        match &self.src {
            Source::Hw { shared, .. } => Some(shared.clone()),
            _ => None,
        }
    }

    pub(super) fn cal_items(&self) -> Vec<Item> {
        // Start while nothing runs, Cancel only while it does (also between the take and the first progress)
        let run = self.cal_owned();
        vec![
            Item::CalCh,
            Item::CalAdc,
            Item::CalZero,
            if run { Item::CalCancel } else { Item::CalStart },
            Item::CalStatus,
        ]
    }

    /// Text about the warm-up for the dialog before the start.
    fn cal_warmup(minutes: f64) -> String {
        if minutes < WARM_UP_MIN {
            format!("NOT WARM YET: on for {:.0} of {:.0} minutes. The result will drift.", minutes, WARM_UP_MIN)
        } else {
            format!("Warmed up: on for {:.0} minutes.", minutes)
        }
    }

    pub(super) fn cal_kind(it: Item) -> Option<Kind> {
        Some(match it {
            // the status is plain text (`Ctl::Text`)
            Item::CalCh | Item::CalZero | Item::CalAdc | Item::CalStatus => Kind::Choice,
            Item::CalStart | Item::CalCancel => Kind::Action,
            _ => return None,
        })
    }

    pub(super) fn cal_label(it: Item) -> Option<&'static str> {
        Some(match it {
            Item::Open(MenuId::SelfCal) => "Self-cal",
            Item::CalCh => "Channels",
            Item::CalZero => "AFE zero",
            Item::CalAdc => "ADC cores",
            Item::CalStart => "Start",
            Item::CalCancel => "Cancel",
            Item::CalStatus => "Status",
            _ => return None,
        })
    }

    pub(super) fn cal_options(&self, it: Item) -> Option<Vec<String>> {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
        Some(match it {
            Item::CalCh => Self::cal_ch_options(n_ch()),
            Item::CalZero | Item::CalAdc => v(&["Off", "On"]),
            _ => return None,
        })
    }

    pub(super) fn cal_value(&self, it: Item) -> Option<String> {
        Some(match it {
            Item::CalCh => {
                if self.cal.ch == 0 {
                    "All".into()
                } else {
                    format!("CH{}", self.cal.ch)
                }
            }
            Item::CalZero => on_off(self.cal.zero),
            Item::CalAdc => on_off(self.cal.adc),
            Item::CalStart | Item::CalCancel => String::new(),
            Item::CalStatus => {
                let text = self.cal_status();
                // The single-column text row has the dialog column minus its label and 4 px gap.
                // Keep the full result for SCPI and the acquisition log; only shorten the menu value.
                let l = self.lay();
                let room = l.dlg_col - l.dlg_label - 4;
                startup::fit_text(self.text_row_font(room, &text), &text, room)
            }
            _ => return None,
        })
    }

    /// The acquisition thread owns a run, the close waits for it (drain.rs), the page offers Cancel and the top bar
    /// shows CAL: from the admission until its result is posted, also between taking the request and the first
    /// progress, when neither shows.
    pub(super) fn cal_owned(&self) -> bool {
        self.cal_shared().is_some_and(|sh| {
            let g = crate::wave::hw(&sh);
            g.cal_progress.is_some() || g.cal_req.is_some() || (self.cal.busy && g.cal_result.is_none())
        })
    }

    /// Progress or the last result.
    pub(super) fn cal_status(&self) -> String {
        let Some(sh) = self.cal_shared() else { return "needs the hardware source".into() };
        let g = crate::wave::hw(&sh);
        if let Some((d, t, s)) = &g.cal_progress {
            return format!("{:.0} % {}", 100.0 * *d as f64 / (*t).max(1) as f64, s);
        }
        // also after the take, until the first progress or the result
        if g.cal_req.is_some() || (self.cal.busy && g.cal_result.is_none()) {
            return "starting ...".into();
        }
        self.cal.last.clone().unwrap_or_else(|| "idle".into())
    }

    pub(super) fn cal_adjust(&mut self, it: Item, d: i32) -> bool {
        match it {
            Item::CalCh => self.cal.ch = Self::cal_ch_step(self.cal.ch, d, n_ch()),
            Item::CalZero => self.cal.zero = !self.cal.zero,
            Item::CalAdc => self.cal.adc = !self.cal.adc,
            Item::CalStatus => {}
            _ => return false,
        }
        true
    }

    pub(super) fn cal_activate(&mut self, it: Item) -> bool {
        match it {
            // a board whose acquisition does not run it (`Board::selfcal`): nothing armed, also from a remote start
            Item::CalStart if !crate::board::Board::selfcal(crate::board::board()) => {
                self.cal.armed = None;
                self.toast("Self-cal is not offered on this board")
            }
            Item::CalStart if self.closing() => self.toast("Shutting down: self-cal not started"),
            // a second request would replace the first one's and clear its cancel (the control FIFO and SCPI do not
            // look at the page); also once the result is posted, until `cal_poll` takes it: the start would clear it
            Item::CalStart if self.cal_owned() || self.cal.busy => self.toast("Self-cal is running"),
            Item::CalStart => {
                let Some(sh) = self.cal_shared() else {
                    self.toast("Self-cal needs the hardware source");
                    return true;
                };
                if self.cal.armed.is_some_and(|t| self.now - t < 10.0) {
                    self.cal.armed = None;
                    let chans = Self::cal_plan(self.cal.ch, n_ch());
                    let mut g = crate::wave::hw(&sh);
                    (g.cal_req, g.cal_result, g.cal_cancel) = (Some((chans, self.cal.zero, self.cal.adc)), None, false);
                    drop(g);
                    self.cal.busy = true;
                    self.toast("Self-cal started");
                } else {
                    self.cal.armed = Some(self.now);
                    self.dialog = Some(vec![
                        "Self-calibration".into(),
                        "Disconnect ALL inputs (no probes, no cables).".into(),
                        Self::cal_warmup(
                            std::fs::read_to_string("/proc/uptime")
                                .ok()
                                .and_then(|t| t.split(' ').next()?.parse::<f64>().ok())
                                .unwrap_or(self.now)
                                / 60.0,
                        ),
                        "Takes about 5 minutes per channel and pass (4 passes).".into(),
                        "The result goes to /oos/cal; /rigol/data stays as it is.".into(),
                        "Press Start again within 10 s to begin.".into(),
                    ]);
                }
            }
            Item::CalCancel => {
                if let Some(sh) = self.cal_shared() {
                    crate::wave::hw(&sh).cal_cancel = true;
                    self.toast("Cancelling self-cal ...");
                }
            }
            _ => return false,
        }
        true
    }

    /// SCPI: the status line of the self-calibration.
    pub fn cal_status_text(&self) -> String {
        self.cal_status()
    }

    /// Remote start through SCPI, `:CALibrate:STARt 0..n[,ZERO]` with its argument as sent (n the channels of the
    /// model): starts without the dialog. A channel that is not a number, a second parameter other than `ZERO` (any
    /// letter case) or a third parameter starts nothing and changes nothing on the page (#1192, #1197): a run of All
    /// takes up to about 80 minutes, a typo must not start it, nor a run without the AFE zero asked for.
    pub fn selfcal_remote(&mut self, arg: &str) -> Result<(), CalRefusal> {
        // a board that does not run it refuses every start as such, before its argument is read
        if !crate::board::Board::selfcal(crate::board::board()) {
            return Err(CalRefusal::NotOffered);
        }
        let p: Vec<&str> = arg.split(',').map(str::trim).collect();
        if p.len() > 2 {
            return Err(CalRefusal::Argument(format!("{arg:?}: a channel and ZERO at most")));
        }
        self.selfcal_remote_start(p[0], &p[1..], false)
    }

    /// Remote start through the control FIFO, `selfcal 0..n [zero] [adc]` split at blanks, the channel first: as
    /// `selfcal_remote`, with the ADC core calibration as a second option.
    pub fn selfcal_remote_words(&mut self, words: &[&str]) -> Result<(), CalRefusal> {
        let (ch, opts) = words.split_first().unwrap_or((&"", &[]));
        self.selfcal_remote_start(ch, opts, true)
    }

    /// The start of both: a board that does not run it starts nothing (`Board::selfcal`), and every argument is checked
    /// before the page changes.
    fn selfcal_remote_start(&mut self, arg: &str, opts: &[&str], adc_ok: bool) -> Result<(), CalRefusal> {
        if !crate::board::Board::selfcal(crate::board::board()) {
            return Err(CalRefusal::NotOffered);
        }
        let n = n_ch();
        let Some(ch) = Self::cal_ch_arg(arg, n) else {
            return Err(CalRefusal::Argument(format!("{arg:?} is not a channel: 0 for All, 1 to {n} for one")));
        };
        let Some((zero, adc)) = Self::cal_opts_arg(opts, adc_ok) else {
            let allowed =
                if adc_ok { "the options are zero and adc, each at most once" } else { "the only option is ZERO" };
            return Err(CalRefusal::Argument(format!("{:?}: {allowed}", opts.join(" "))));
        };
        self.cal.adc = adc;
        self.cal.ch = ch;
        self.cal.zero = zero;
        self.cal.armed = Some(self.now);
        self.cal_activate(Item::CalStart);
        Ok(())
    }

    /// Remote cancel (`:CALibrate:CANCel`, `selfcal cancel`): as Cancel on the page.
    pub fn selfcal_remote_cancel(&mut self) {
        self.cal_activate(Item::CalCancel);
    }

    /// Close begins (drain.rs): a run the acquisition thread has not taken yet is dropped, one still measuring is
    /// cancelled, as Cancel does, and writes nothing; one that has begun to write its files finishes them. The drain
    /// waits for its result (`cal_owned`).
    pub(super) fn cal_close(&mut self) {
        self.cal.armed = None;
        if let Some(sh) = self.cal_shared() {
            let mut g = crate::wave::hw(&sh);
            // a request not taken yet never gets a result
            if g.cal_req.take().is_some() {
                self.cal.busy = false;
            }
            // reset by the next start of a run, so a cancel with nothing running is harmless
            g.cal_cancel = true;
        }
    }

    /// The Channels list for a model with `channels` analog inputs (`n_ch()`, from `platform().caps`): All, then
    /// CH1..CHn.
    fn cal_ch_options(channels: usize) -> Vec<String> {
        std::iter::once("All".to_string()).chain((1..=channels).map(|c| format!("CH{c}"))).collect()
    }

    /// One step through the Channels list (All, CH1..CHn), cycling.
    fn cal_ch_step(ch: usize, d: i32, channels: usize) -> usize {
        (ch as i32 + d).rem_euclid(channels as i32 + 1) as usize
    }

    /// The channel of the remote start (`selfcal`, `:CALibrate:STARt`): 0 = All, a number above the model's channels
    /// its last channel, also one too large for `usize`; anything else (empty, negative, `CH2`, `2.0`) is none.
    fn cal_ch_arg(arg: &str, channels: usize) -> Option<usize> {
        let digits = arg.strip_prefix('+').unwrap_or(arg);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(digits.parse::<usize>().map_or(channels, |c| c.min(channels)))
    }

    /// The options after the channel of a remote start: `ZERO` (the AFE zero) and, with `adc_ok`, `ADC` (the ADC
    /// cores), any letter case, each at most once; (zero, adc), or None for any other word.
    fn cal_opts_arg(opts: &[&str], adc_ok: bool) -> Option<(bool, bool)> {
        let zero = opts.iter().filter(|o| kw(o, "ZERO")).count();
        let adc = if adc_ok { opts.iter().filter(|o| kw(o, "ADC")).count() } else { 0 };
        (zero <= 1 && adc <= 1 && zero + adc == opts.len()).then_some((zero == 1, adc == 1))
    }

    /// The channel indices a run calibrates: every channel of the model for All, else the one chosen.
    fn cal_plan(ch: usize, channels: usize) -> Vec<usize> {
        match ch.min(channels) {
            0 => (0..channels).collect(),
            c => vec![c - 1],
        }
    }

    /// Per frame: pick up a finished run.
    pub(super) fn cal_poll(&mut self) {
        let Some(sh) = self.cal_shared() else { return };
        let r = crate::wave::hw(&sh).cal_result.take();
        if let Some(r) = r {
            self.cal.busy = false;
            let s = match r {
                Ok(s) => format!("done: {}", s),
                Err(e) => format!("failed: {}", e),
            };
            self.toast(&format!("Self-cal {}", s.split(':').next().unwrap_or("")));
            self.cal.last = Some(s);
        }
    }

    /// Progress banner over the plot while a run is active.
    pub(super) fn draw_cal_banner(&self, cv: &mut Canvas) {
        let Some(sh) = self.cal_shared() else { return };
        let p = crate::wave::hw(&sh).cal_progress.clone();
        let Some((d, t, s)) = p else { return };
        let a = self.plot.area;
        let f = self.fonts();
        let txt = format!(
            "Self-cal {:.0} %  {}  (inputs disconnected; Cancel in System > Self-cal)",
            100.0 * d as f64 / t.max(1) as f64,
            s
        );
        let r = Rect::new(a.x + 20, a.y + a.h / 2 - 20, a.w - 40, 40);
        cv.round(r, 6, CAL_BANNER, 240);
        let bar = Rect::new(r.x, r.y + r.h - 4, (r.w as f64 * d as f64 / t.max(1) as f64) as i32, 4);
        cv.fill(bar, ACCENT);
        cv.text_in(&f.sb, r, 1, &txt, TEXT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // the DHO800/DHO900's model table (`oos_hal::dho::target::MODEL_TABLE`)
    #[cfg(oos_board = "dho")]
    #[test]
    fn selfcal_offers_and_runs_only_the_channels_of_the_model() {
        // #1173: a DHO802 or DHO812 has two analog inputs; its list, All and the remote start stop at CH2
        let want = [
            ("DHO802", 2),
            ("DHO804", 4),
            ("DHO812", 2),
            ("DHO814", 4),
            ("DHO824", 4),
            ("DHO914", 4),
            ("DHO914-EDU", 4),
            ("DHO914S", 4),
            ("DHO924", 4),
            ("DHO924S", 4),
            ("DHO924-EDU", 4),
            // the series forced by hand when the model is unreadable
            ("DHO900", 4),
        ];
        // every entry of the model table, so that a new model needs its line here
        let table: Vec<&str> = oos_hal::dho::target::MODEL_TABLE.iter().map(|e| e.0).collect();
        let listed: Vec<&str> = want.iter().map(|e| e.0).collect();
        assert!(table.iter().all(|m| listed.contains(m)), "the model table {table:?} has a model not in {listed:?}");
        for (model, n) in want {
            let channels = oos_hal::model::lookup(model).unwrap().channels.min(NCH);
            assert_eq!(channels, n, "{model}");
            let names: Vec<String> = (1..=n).map(|c| format!("CH{c}")).collect();
            assert_eq!(Ui::cal_ch_options(channels), [vec!["All".to_string()], names].concat(), "{model}");
            // the knob cycles through All and the model's channels, both ways
            let mut ch = 0;
            for step in 1..=n + 1 {
                ch = Ui::cal_ch_step(ch, 1, channels);
                assert_eq!(ch, step % (n + 1), "{model}");
            }
            assert_eq!(Ui::cal_ch_step(0, -1, channels), n, "{model}");
            // All runs every channel of the model, a single channel only itself
            assert_eq!(Ui::cal_plan(0, channels), (0..n).collect::<Vec<_>>(), "{model}");
            for c in 1..=n {
                assert_eq!(Ui::cal_plan(c, channels), vec![c - 1], "{model}");
            }
            // a remote number above the model's channels is its last one; what is not a number is no channel (#1192)
            assert_eq!(Ui::cal_ch_arg("0", channels), Some(0), "{model}");
            assert_eq!(Ui::cal_ch_arg("1", channels), Some(1), "{model}");
            assert_eq!(Ui::cal_ch_arg("4", channels), Some(n), "{model}");
            assert_eq!(Ui::cal_ch_arg("9", channels), Some(n), "{model}");
            assert_eq!(Ui::cal_ch_arg("+1", channels), Some(1), "{model}");
            assert_eq!(Ui::cal_ch_arg("99999999999999999999999", channels), Some(n), "{model}: above usize");
            for bad in ["x", "", "+", "CH2", "-1", "2.0", " 2", "1e3"] {
                assert_eq!(Ui::cal_ch_arg(bad, channels), None, "{model} {bad:?}");
            }
        }
        // the page and the remote start take the unit's model (the host's is a DHO924S)
        let shared: crate::board::HwShared = Default::default();
        let mut u = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        assert_eq!(u.cal_options(Item::CalCh).unwrap().len(), n_ch() + 1);
        u.selfcal_remote("0").unwrap();
        assert_eq!(crate::wave::hw(&shared).cal_req.as_ref().unwrap().0, (0..n_ch()).collect::<Vec<_>>());
    }

    // Break it catches (#1192): a remote start with a channel that is not a number running All (up to about
    // 80 minutes), or leaving the page's Channels, AFE zero and ADC cores changed by the refused start; a number above
    // the model's channels not running its last one.
    // the self-calibration of a board that offers it (`Board::selfcal`)
    #[cfg(oos_board = "dho")]
    #[test]
    fn a_remote_start_without_a_channel_number_starts_nothing() {
        let shared: crate::board::HwShared = Default::default();
        let mut u = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        u.cal.ch = 1;
        let e = u.selfcal_remote_words(&["CH2", "zero", "adc"]).unwrap_err();
        assert_eq!(e, CalRefusal::Argument(format!("\"CH2\" is not a channel: 0 for All, 1 to {} for one", n_ch())));
        // the control FIFO's line, as `:CALibrate:STARt` (scpi/tests/system.rs)
        for bad in ["CH2", "-1", "2.0", "all", "x1"] {
            crate::cmd::run(&mut u, &format!("selfcal {bad} zero adc"));
            assert!(crate::wave::hw(&shared).cal_req.is_none(), "{bad:?} started a run");
            assert_eq!((u.cal.ch, u.cal.zero, u.cal.adc, u.cal.armed), (1, false, false, None), "{bad:?}");
            assert!(!u.cal.busy && !u.cal_owned(), "{bad:?}");
        }
        crate::cmd::run(&mut u, "selfcal 9 zero");
        assert_eq!(crate::wave::hw(&shared).cal_req.as_ref().unwrap().0, vec![n_ch() - 1]);
        assert!(u.cal.zero && !u.cal.adc);
        crate::cmd::run(&mut u, "selfcal cancel");
        assert!(crate::wave::hw(&shared).cal_cancel);
    }

    // Break it catches (#1197): a remote start with a second parameter other than ZERO (`2,BOGUS`) or a third one
    // running without the AFE zero or with the rest ignored; the check made after the page's Channels, AFE zero, ADC
    // cores or Start were changed; ZERO in another letter case refused.
    // the self-calibration of a board that offers it (`Board::selfcal`)
    #[cfg(oos_board = "dho")]
    #[test]
    fn a_remote_start_with_an_unknown_option_starts_nothing() {
        let fresh = || {
            let shared: crate::board::HwShared = Default::default();
            let mut u = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
            (u.cal.ch, u.cal.zero, u.cal.adc) = (1, true, true);
            (shared, u)
        };
        let n = n_ch();
        let (shared, mut u) = fresh();
        let e = u.selfcal_remote("2,BOGUS").unwrap_err();
        assert_eq!(e.to_string(), "\"BOGUS\": the only option is ZERO");
        let e = u.selfcal_remote_words(&["2", "zero", "x"]).unwrap_err();
        assert_eq!(e.to_string(), "\"zero x\": the options are zero and adc, each at most once");
        assert_eq!(
            u.selfcal_remote("2,ZERO,ZERO").unwrap_err().to_string(),
            "\"2,ZERO,ZERO\": a channel and ZERO at most"
        );
        let scpi = ["2,BOGUS", "2,", "2,ZER", "2,ZEROS", "2,ADC", "2,ZERO,ZERO", "2,ZERO,BOGUS", "0,zero,", "2,1"];
        let fifo = ["2 bogus", "2 zero bogus", "2 zero zero", "2 adc adc", "2 zero adc x", "2 adc zero adc"];
        for bad in scpi.iter().map(|a| (true, a)).chain(fifo.iter().map(|a| (false, a))) {
            if bad.0 {
                assert!(u.selfcal_remote(bad.1).is_err(), "{bad:?}");
            } else {
                crate::cmd::run(&mut u, &format!("selfcal {}", bad.1));
            }
            assert!(crate::wave::hw(&shared).cal_req.is_none(), "{bad:?} started a run");
            assert_eq!((u.cal.ch, u.cal.zero, u.cal.adc, u.cal.armed), (1, true, true, None), "{bad:?}");
            assert!(!u.cal.busy && !u.cal_owned(), "{bad:?}");
        }
        // the valid forms: (SCPI argument or FIFO words, channels, AFE zero, ADC cores)
        let all: Vec<usize> = (0..n).collect();
        let good: [(bool, &str, Vec<usize>, bool, bool); 10] = [
            (true, "0", all.clone(), false, false),
            (true, "2,ZERO", vec![1], true, false),
            (true, "2,Zero", vec![1], true, false),
            (true, "  3 ,  zero", vec![2], true, false),
            (true, "+1", vec![0], false, false),
            (true, "01,ZERO", vec![0], true, false),
            (true, "9", vec![n - 1], false, false),
            (false, "2 zero", vec![1], true, false),
            (false, "0 ADC Zero", all, true, true),
            (false, "1 adc", vec![0], false, true),
        ];
        for (scpi, arg, chans, zero, adc) in good {
            let (shared, mut u) = fresh();
            if scpi {
                u.selfcal_remote(arg).unwrap();
            } else {
                crate::cmd::run(&mut u, &format!("selfcal {arg}"));
            }
            assert_eq!(crate::wave::hw(&shared).cal_req, Some((chans, zero, adc)), "{arg:?}");
        }
    }

    #[test]
    fn selfcal_status_failure_fits_its_row() {
        let shared: crate::board::HwShared = Default::default();
        let mut u = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
        let failure = "ADC offsets of mode 2 did not converge: [-128, -128, -128, -128, 127, 127, 127, 127]";
        crate::wave::hw(&shared).cal_result = Some(Err(failure.into()));
        u.cal_poll();
        let full = format!("failed: {failure}");
        for scr in lint::SCREENS {
            for ts in TEXT_SIZES {
                u.scr = scr;
                u.m.text_size = ts;
                u.relayout();
                u.open_menu(MenuId::SelfCal);
                let row = u.dlg_layout().unwrap().rows.into_iter().find(|r| r.it == Item::CalStatus).unwrap();
                let text = u.value(Item::CalStatus);
                assert!(u.text_row_font(row.ctrl.w, &text).width(&text) <= row.ctrl.w, "{text}");
                assert!(text.starts_with("failed: ADC offsets"));
                assert_eq!(u.cal_status_text(), full);
            }
        }
    }
}
