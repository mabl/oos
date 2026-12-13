// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The HighRes filters: symmetric 64-tap low-pass designs on the ordinary sample grid.

use super::*;
use crate::mho::fir::plan::{emit, load, Control, Event, PairPhase};
use crate::mho::fir::{construction, has_wrap_margin, Tap23, TAPS};
use std::sync::OnceLock;

fn coefficients(profile: HighRes) -> &'static [Tap23; TAPS] {
    static SIX: OnceLock<[Tap23; TAPS]> = OnceLock::new();
    static EIGHT: OnceLock<[Tap23; TAPS]> = OnceLock::new();
    let cache = match profile {
        HighRes::Six => &SIX,
        HighRes::Eight => &EIGHT,
    };
    cache.get_or_init(|| {
        let (taps, _) = construction::high_res(profile);
        assert!(has_wrap_margin(&taps));
        taps
    })
}

impl<I: Io> Seq<'_, I> {
    fn fir_event(&mut self, event: Event) {
        let control = match event {
            Event::Control(Control::Bypass) => spu::FIR_BYPASS,
            Event::Control(Control::Load) => spu::FIR_LOAD,
            Event::Control(Control::Enabled) => 0,
            Event::OutputCount64 => return self.w(spu::FIR_OUTPUT, spu::FIR_OUTPUT_COUNT),
            Event::Coefficient { bank, index, value } => {
                return self.w(spu::FIR_COEFFICIENT, value.pack(bank, index).expect("FIR writer address"));
            }
        };
        self.s.s1098 = (self.s.s1098 & !(spu::FIR_BYPASS | spu::FIR_LOAD)) | control;
        self.w(spu::FIR, self.s.s1098);
    }

    pub(super) fn configure_fir(&mut self, mode: Processing) {
        // All four requests select the same profile. An enabled but masked-out
        // request skips the writer entirely, including the control writes.
        // A complete pair request consumes both halves of the bank cycle.
        let (taps, expected) = match mode {
            Processing::HighRes(profile) => (Some(coefficients(profile)), Control::Enabled),
            _ => (None, Control::Bypass),
        };
        let (actions, _) = load(self.s.shape, PairPhase::First, [taps; 4], expected).expect("own FIR loader");
        emit(&actions, |event| self.fir_event(event));
    }
}

/// Write a loader trace through the writer onto a mock bus and check every word.
#[cfg(test)]
pub(crate) fn check_writes(trace: &[Event]) {
    const OTHER: u32 = 0xa5a5_0010;
    let mut board = super::tests::Board::default();
    let mut scope = Scope { s1098: OTHER | 1, ..Scope::default() };
    scope.with(&mut board, |q| trace.iter().for_each(|&event| q.fir_event(event)));
    let words: Vec<_> = trace
        .iter()
        .map(|event| match *event {
            Event::Control(Control::Bypass) => ('w', 0x1098, OTHER | 1),
            Event::Control(Control::Load) => ('w', 0x1098, OTHER | 2),
            Event::Control(Control::Enabled) => ('w', 0x1098, OTHER),
            Event::OutputCount64 => ('w', 0x10a0, 64),
            Event::Coefficient { bank, index, value } => {
                ('w', 0x109c, (bank as u32) << 30 | (index as u32) << 23 | value.bits())
            }
        })
        .collect();
    assert_eq!(board.log, words);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::first_frame::tests::{writes_to, Board};

    #[test]
    fn both_quantized_designs_match_the_constructed_words() {
        for (profile, sum) in [(HighRes::Six, 10_000), (HighRes::Eight, 10_002)] {
            let (words, denominator) = construction::high_res(profile);
            assert_eq!(denominator, sum);
            assert_eq!(&words, coefficients(profile));
        }
    }

    #[test]
    fn fir_uploads_one_or_two_groups_and_bypasses_on_exit() {
        for (pair, channel) in [
            (false, SingleChannel::Ch1),
            (false, SingleChannel::Ch4),
            (true, SingleChannel::Ch1),
            (true, SingleChannel::Ch4),
        ] {
            let mut board = Board::default();
            let mut scope = Scope { shape: test_shape(pair, channel), ..Scope::default() };
            let w = (wpu(1.0), Band::Full);
            let mode = Processing::HighRes(HighRes::Eight);
            let v = scope
                .horizontal_for_mode(&mut board, (&FIRST_HORIZONTAL, mode), w, pair.then_some(w), Sweep::Auto)
                .unwrap();
            assert_eq!(fine_code(&v, 0), 6);
            let delays = writes_to(&board, spu::FINE_DELAY_MAIN);
            assert!(delays[1..].iter().all(|word| word & spu::DELAY_CODE == 6));
            assert_eq!(writes_to(&board, spu::FIR), if pair { vec![2, 0, 2, 0] } else { vec![2, 0] });
            let words = writes_to(&board, spu::FIR_COEFFICIENT);
            assert_eq!(words.len(), 256);
            let taps = coefficients(HighRes::Eight);
            for (i, &word) in words.iter().enumerate() {
                let bank = i / 64;
                let index = i % 64;
                let tap = if pair { bank % 2 + 2 * (index % 32) } else { bank + 4 * (index % 16) };
                assert_eq!(word, ((bank as u32) << 30) | ((index as u32) << 23) | taps[tap].bits());
            }
            let mut board = Board::default();
            let v = scope.horizontal_for(&mut board, &FIRST_HORIZONTAL, w, pair.then_some(w), Sweep::Auto).unwrap();
            assert_eq!(fine_code(&v, 0), 7);
            assert_eq!(writes_to(&board, spu::FIR), [1; 4]);
            assert!(writes_to(&board, spu::FIR_COEFFICIENT).is_empty());
        }
    }
}
