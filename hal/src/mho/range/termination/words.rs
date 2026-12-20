// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Synthetic DC round trips. The trace describes proposed words only. Even a complete
//! trace cannot establish physical actuation, disconnection or a safe recovery sequence.

use super::*;

mod tests;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Input {
    afe: AfeShadow,
    gear: u8,
    wave: Wpu,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    Control(u32), // 0x1000
    Write(u8, u16),
    Gear(u8),
    Status(Option<u16>), // register 0, including failed reads
}

#[derive(Default)]
struct Trace {
    events: Vec<(AnalogChannel, Event)>,
    interrupt_before: Option<usize>,
}

impl Trace {
    fn record(&mut self, ch: AnalogChannel, event: Event) -> Option<()> {
        if self.interrupt_before == Some(self.events.len()) {
            return None;
        }
        self.events.push((ch, event));
        Some(())
    }

    fn status(&mut self, ch: AnalogChannel, value: Option<u16>) -> Option<()> {
        self.record(ch, Event::Status(value))?;
        (value? & 0x10 == 0).then_some(())
    }
}

// Keep the control word's other fields across both brackets.
const CONTROL: u32 = 2;

impl Input {
    fn field(&mut self, t: &mut Trace, r: u8, mask: u16, value: u16) -> Option<()> {
        let word = &mut self.afe.words[r as usize];
        let next = (*word & !mask) | value;
        t.record(self.afe.channel, Event::Write(r, next))?;
        *word = next;
        Some(())
    }

    fn begin(&mut self, t: &mut Trace, selector: u32, high: bool) -> Option<()> {
        let bits = afe_init::filter_triplet(selector, high)?.bits();
        self.field(t, afe_init::FILTER_REG, afe_init::FILTER_MASK, bits)?;
        t.record(self.afe.channel, Event::Control(CONTROL | ff::BRACKET))
    }

    fn finish(&mut self, t: &mut Trace, dac: u16, wave: Wpu) -> Option<()> {
        let ch = self.afe.channel;
        t.record(ch, Event::Control(CONTROL))?;
        t.record(ch, Event::Control(CONTROL | ff::BRACKET))?;
        self.field(t, 0x28, u16::MAX, dac)?;
        t.record(ch, Event::Control(CONTROL))?;
        self.wave = wave;
        Some(())
    }

    fn enter(&mut self, t: &mut Trace, low: &Low) -> Option<()> {
        self.begin(t, low.selection.selector, false)?;
        let [input, vga, att, sga, sgar, mux, muxr, _] = low.record.g.map(|v| v as u16);
        let mode = if input == 0 { 0x6000 } else { 0x2000 };
        // Release high, then set input, VGA, attenuator, SGA, SGAR, muxes and buffer.
        self.field(t, 0x23, 0x3800, 0)?;
        self.field(t, 0x29, 0x0300, 0x0300)?;
        self.field(t, 0x2a, 0xc000, 0xc000)?;
        self.field(t, 7, 0x6000, mode)?;
        self.field(t, 0x2f, 1, 1)?;
        self.field(t, 7, 0x6000, mode)?;
        self.field(t, 0x2c, 0x0c00, vga << 10)?;
        self.field(t, 0x2c, 0xc000, att << 14)?;
        self.field(t, 7, 0x6000, mode)?;
        self.field(t, 0x2c, 3, sga)?;
        self.field(t, 0x2d, 0xc000, sgar << 14)?;
        self.field(t, 0x2e, 0x3800, mux << 11)?;
        self.field(t, 0x2e, 0xc000, muxr << 14)?;
        self.field(t, 0x2b, 0x4c00, 0x4c00)?;
        t.record(self.afe.channel, Event::Gear(input as u8))?;
        self.gear = input as u8;
        let [v, a, b, c, d] = low.zero;
        match vga {
            0 => {
                self.field(t, 0x32, 0x3f00, (v >> 3) << 8)?;
                self.field(t, 0x36, 0x7000, (v & 7) << 12)?;
            }
            1 => {
                self.field(t, 0x2c, 0x0030, (v >> 7) << 4)?;
                self.field(t, 0x36, 0x0fe0, (v & 127) << 5)?;
            }
            _ => {
                self.field(t, 0x2c, 0x03c0, (v >> 5) << 6)?;
                self.field(t, 0x36, 0x001f, v & 31)?;
            }
        }
        self.field(t, 0x2d, 0x3fff, a << 7 | b)?;
        self.field(t, 6, 0x7f7f, c | d << 8)?;
        self.finish(t, low.dac, low.wave)
    }

    /// Only the two clear-bit mode observations are covered. In that case the high
    /// preset is omitted. Restore the original high range from its checked fields.
    fn back(&mut self, t: &mut Trace, high: &Cal, before: Input, status: [Option<u16>; 2]) -> Option<()> {
        self.begin(t, high.selection.selector, true)?;
        t.status(self.afe.channel, status[0])?;
        self.field(t, 0x2f, 1, 0)?;
        self.field(t, 0x2c, 0, 0xcc00)?;
        self.field(t, 0x2d, 0, 0xc000)?;
        t.status(self.afe.channel, status[1])?;

        // The high range is unchanged. Recover the order from its ordinary application
        // on the original high shadow, skipping the release and preset. The first SGA
        // and mux words still carry the low range's SGAR and MUXR until the next write.
        let mut reference = before.afe.words;
        let dac = reference[0x28];
        let ordinary = afe_range(&mut reference, high, dac, false).ok()?;
        let (prefix, rest) = ordinary.split_at_checked(7)?;
        if prefix[0] != AfeOp::Bracket(true) {
            return None;
        }
        for (op, reg) in prefix[1..].iter().zip([0x2f, 0x2c, 0x2d, 0x23, 0x29, 0x2a]) {
            if !matches!(op, AfeOp::Write(r, _) if *r == reg) {
                return None;
            }
        }
        let mut sga = true;
        let mut mux = true;
        for &op in rest {
            match op {
                AfeOp::Write(r, word) => {
                    let mask = match r {
                        0x2a if std::mem::take(&mut sga) => 0x3fff,
                        0x2e if std::mem::take(&mut mux) => 0x3fff,
                        _ => u16::MAX,
                    };
                    self.field(t, r, mask, word & mask)?;
                }
                AfeOp::Gear(g) => {
                    t.record(self.afe.channel, Event::Gear(g))?;
                    self.gear = g;
                }
                AfeOp::Bracket(false) => return self.finish(t, dac, before.wave),
                _ => return None,
            }
        }
        None
    }
}

/// Refusal before entry leaves the original state. Once the comparison starts, an
/// interruption at either impedance leaves that input unknown and preserves the trace.
fn compare(
    inputs: &mut [Option<Input>; 4],
    ch: AnalogChannel,
    high: &Cal,
    low: &Low,
    status: [Option<u16>; 2],
    t: &mut Trace,
) -> Option<()> {
    let slot = &mut inputs[ch.index()];
    let before = (*slot)?;
    let mut s = before.afe.words;
    if before.afe.channel != ch
        || high.selection.channel != ch.index()
        || low.selection.channel != ch.index()
        || before.wave != wpu(high.record.gain)
        || before.gear != GEAR_HIZ[high.input() + 1].code()
        || s[7] & 0xe000 != (DC_COUPLING | hiz_mode(high.input() == 0))
        || s[0x2a] & afe_init::A_READ_CLEAR != 0
        || s[0x2b] & (afe_init::B_READ_CLEAR | afe_init::FUSE_TYPE) != 0
    {
        return None;
    }
    // A settled high range, including the zero-offset DAC, must be a fixed point.
    afe_input(&mut s, high, OffsetDac::of(high).code(0)).ok()?;
    if s != before.afe.words {
        return None;
    }
    let mut current = slot.take()?;
    current.enter(t, low)?;
    current.back(t, high, before, status)?;
    *slot = Some(current);
    Some(())
}
