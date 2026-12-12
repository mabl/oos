// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! CH1+CH4's shared setup and the physical-channel to acquisition-lane mappings.

use super::*;
use crate::mho::range::ChannelAdc;
#[cfg(test)]
use crate::mho::tpu::Slope;

/// Physical capture mask and payload order of the supported pair.
pub const PAIR_MASK: u32 = 0b1001;
pub const PAIR_CHANNELS: [SingleChannel; 2] = [SingleChannel::Ch1, SingleChannel::Ch4];

/// One input's waveform and filter setting, in physical input order for a pair.
pub type Wave = (Wpu, Band);

/// Stock's channel delay point time, distinct from the board-relative delay.
const CHANNEL_DELAY_POINT_FS: u32 = 250_000;
const PAIR_CHANNEL_DELAY_BASE: u32 = 240;

impl Frame {
    /// Ordinary CH1+CH4 payload: LE16 words alternate CH1, CH4 at each sample index.
    /// This is the stock CPU's association; physical alignment is open (G-ACQ-26).
    pub fn pair_codes(&self) -> [Vec<u16>; 2] {
        std::array::from_fn(|lane| self.lane_codes(LaneMode::Pair, lane).expect("pair lane"))
    }

    /// Copy the LE16 sample words belonging to one wire lane, in time order.
    pub fn lane_codes(&self, layout: LaneMode, lane: usize) -> Option<Vec<u16>> {
        let lanes = layout.lanes() as usize;
        (lane < lanes).then(|| self.codes.iter().skip(lane).step_by(lanes).copied().collect())
    }
}

/// Stock splits the board-relative time on a four-point grid, then rebases
/// the remainders to the trigger source. The channel-delay port divides the
/// coarse part by two points for lane mode 2 (not the split's four).
fn pair_delays(inputs: PairInputs, master: SingleChannel, channel_fs: [i64; 4], probe_fs: [i32; 4]) -> (u32, [i64; 2]) {
    let j = master.index();
    let a = BOARD_DELAY_FS;
    let mut board = [if j < 2 { -a } else { a }; 4];
    board[j] = 0;
    match master {
        SingleChannel::Ch2 => board[0] = -board[0],
        SingleChannel::Ch3 => board[3] = -board[3],
        _ => {}
    }
    let totals =
        std::array::from_fn::<_, 4, _>(|i| channel_fs[i].wrapping_add(i64::from(probe_fs[i])).wrapping_add(board[i]));
    let grid = i64::from(CHANNEL_DELAY_POINT_FS.wrapping_mul(4));
    let coarse = totals.map(|t| t / grid * grid);
    let residual = std::array::from_fn::<_, 4, _>(|i| totals[i].wrapping_sub(coarse[i]));
    let divisor = i64::from(CHANNEL_DELAY_POINT_FS.wrapping_mul(2));
    let code = |i: usize| PAIR_CHANNEL_DELAY_BASE.wrapping_add((coarse[i] / divisor) as u32) & spu::CHANNEL_DELAY_LOW;
    let [first, second] = inputs.channels().map(SingleChannel::index);
    let packed = (code(first) << spu::CHANNEL_DELAY_HIGH_SHIFT) | code(second);
    (packed, [first, second].map(|i| residual[i].wrapping_sub(residual[j])))
}

/// Round the full pair fine code to the nearest sample, with ties away from zero.
/// Stock truncates: in a centred record with CH1 triggering, CH4's −250 ps
/// board residual lowers `7 * dt` to code 6 while CH1 stays at 7. Both codes
/// are 7 with CH4 triggering. On unit 2 (2026-12-11), OOS using truncation
/// showed a 20 ns change in live CH4−CH1 crossing delay at 50 MSa/s when the
/// source changed. Playback with bit 30 clear moved each lane by its fine code
/// in whole samples. Rounding keeps the centred codes equal at these rates.
fn pair_fine_code(v: &View, residual: i64) -> u32 {
    let (numerator, SamplePeriod(period)) = fine_numerator(v, SignedResidual(residual));
    let remainder = numerator % period;
    let magnitude = remainder.abs();
    let adjustment = if magnitude >= period - magnitude { remainder.signum() } else { 0 };
    (numerator / period + adjustment) as u32
}

impl<I: Io> Seq<'_, I> {
    /// Program the two channel-delay words and return the residuals for the
    /// main waveform timing in the same pass, using one trigger source.
    pub(super) fn channel_delays(&mut self) -> [i64; 4] {
        // OOS does not supply channel or probe deskew (G-ACQ-26).
        let (word, residual) = if let Some(inputs) = self.s.shape.pair_inputs() {
            let (word, [a, b]) = pair_delays(inputs, self.s.channel(), [0; 4], [0; 4]);
            (word, [a, b, 0, 0])
        } else {
            let ch = self.s.channel().index();
            let (coarse, residual) = single_residuals(self.s.channel());
            if self.s.shape.lane_mode() == LaneMode::Quad {
                let [a, b, c, d] =
                    coarse.map(|t| ((120 + t / (4 * i64::from(CHANNEL_DELAY_POINT_FS))) as u32) & 0xffff);
                self.s.s1084 = c << spu::CHANNEL_DELAY_HIGH_SHIFT | d;
                (a << spu::CHANNEL_DELAY_HIGH_SHIFT | b, residual)
            } else {
                let code = channel_delay_code(coarse[ch]) << spu::CHANNEL_DELAY_HIGH_SHIFT;
                ((self.s.s1080 & spu::CHANNEL_DELAY_LOW) | code, [residual[ch], 0, 0, 0])
            }
        };
        self.s.s1080 = word;
        self.w(spu::CHANNEL_DELAY[0], word);
        self.w(spu::CHANNEL_DELAY[1], self.s.s1084);
        residual
    }

    pub(super) fn delay_word(&mut self, register: u32, selector: u32, code: u32) {
        self.s.delay = ReadoutDelay(self.s.delay).select(selector, code);
        self.w(register, self.s.delay);
    }

    pub(super) fn fine_delay(&mut self, v: &View, residual: [i64; 4]) {
        self.s.delay = ReadoutDelay(self.s.delay).enable(0);
        self.w(spu::FINE_DELAY_MAIN, self.s.delay);
        if self.s.pair() {
            for (i, r) in residual[..2].iter().copied().enumerate() {
                // HighRes deliberately biases the fine numerator by half a
                // point. Do not round that bias away with the ordinary pair
                // alignment correction: these modes use different timing.
                let code =
                    if matches!(v.processing, Processing::HighRes(_)) { fine_code(v, r) } else { pair_fine_code(v, r) };
                self.delay_word(spu::FINE_DELAY_MAIN, i as u32 + 1, code);
            }
        } else if self.s.shape.lane_mode() == LaneMode::Quad {
            for (lane, term) in residual.into_iter().enumerate() {
                self.delay_word(spu::FINE_DELAY_MAIN, 1 << lane, pair_fine_code(v, term));
            }
        } else {
            self.delay_word(spu::FINE_DELAY_MAIN, spu::FINE_LANE, fine_code(v, residual[0]));
        }
    }

    pub(super) fn grouped_coarse_gain(&mut self, lane: usize, w: &Wpu) {
        let mask = if self.s.pair() { 0xffff << (16 * lane) } else { 0xff << (8 * lane) };
        self.s.fpga.s105c = (self.s.fpga.s105c & !mask) | (coarse_gain_word(w.code) & mask);
        self.w(start::COARSE_GAIN, self.s.fpga.s105c);
    }

    pub(super) fn configure_wpu(&mut self, waves: [Option<Wave>; 4]) {
        if self.s.lanes() == 1 {
            self.wpu(&waves[0].expect("single waveform").0);
            return;
        }
        for (i, wave) in waves.iter().enumerate() {
            if let Some((w, _)) = wave {
                self.grouped_coarse_gain(i, w);
            }
        }
        // A three-input selection still transports all four slots. Leave its
        // inactive front end and coarse-gain byte alone, but set a flat waveform.
        let inactive = wpu_of(1.0, Coupling::Gnd, 0, SCALE_NV);
        if self.s.pair() {
            let [a, b, _, _] = waves.map(|wave| wave.map_or(inactive, |(w, _)| w));
            self.wave_words([a, b, a, b]);
        } else {
            self.wave_words(waves.map(|wave| wave.map_or(inactive, |(w, _)| w)));
        }
    }

    pub(super) fn wpu(&mut self, w: &Wpu) {
        self.s.fpga.s105c = coarse_gain_word(w.code);
        self.w(start::COARSE_GAIN, self.s.fpga.s105c);
        self.wave_words([*w; 4]);
    }

    fn wave_words(&mut self, w: [Wpu; 4]) {
        // The WPU words repeat A,B,A,B, unlike the grouped coarse gain and filter fields.
        for (regs, words) in [
            (spu::MAIN_GAINS, w.map(|w| w.gain_word)),
            (spu::MAIN_OFFSETS, w.map(|w| w.offset_word)),
            (spu::ZOOM_GAINS, w.map(|w| w.gain_word)),
            (spu::ZOOM_OFFSETS, w.map(|w| w.offset_word)),
        ] {
            for (i, r) in regs.into_iter().enumerate() {
                self.w(r, words[i]);
            }
        }
    }
}

/// Configure the admitted pair with the selected comparator. The two AFE shadows and calibration
/// records are in physical channel order. Publish no scope or AFE state on a failure.
pub(super) fn start_pair(
    io: &mut impl Io,
    (source, channels): (AnalogChannel, [(&Cal, &Settings); 2]),
    h: &Horizontal,
    adc: (&mut Shadows, &mut Fpga),
    afe: &mut [AfeShadow; 2],
    mode: &PairMode,
) -> Result<(Scope, View), String> {
    let [(a, sa), (b, sb)] = channels;
    let a = Cal { adc: ChannelAdc::Pair(mode.clone()), ..a.clone() };
    let b = Cal { adc: ChannelAdc::Pair(mode.clone()), ..b.clone() };
    let mut shadows = [Some(afe[0]), Some(afe[1]), None, None];
    let result = grouped::start_group(
        io,
        AcquisitionShape::from_mask(9, source)?,
        [Some((&a, sa)), Some((&b, sb)), None, None],
        h,
        adc,
        &mut shadows,
    )?;
    *afe = [shadows[0].expect("first pair shadow"), shadows[1].expect("second pair shadow")];
    Ok(result)
}

impl Scope {
    pub(super) fn filter_mask(&self, lane: usize) -> u32 {
        let bit = spu::FILTER_FLAGS.trailing_zeros() as usize;
        match self.shape.lane_mode() {
            LaneMode::Single => spu::FILTER_FLAGS,
            LaneMode::Pair => 0b11 << (bit + 2 * lane),
            LaneMode::Quad => 1 << (bit + lane),
        }
    }

    /// Physical inputs of the frame, independent of the trigger source for the pair.
    pub fn mask(&self) -> u32 {
        self.shape.mask()
    }

    /// Sample words per time index of a wire frame.
    pub fn lanes(&self) -> u32 {
        self.shape.lanes()
    }

    /// Change the comparator source with no capture armed. Stock reconfigures
    /// acquisition on a trigger demand change even if the capture mask stays
    /// the same. Apply the channel, coarse and fine delay writers in that pass
    /// at the requested horizontal setting, not a fine-only update at the old rate.
    #[cfg(test)]
    pub(super) fn pair_trigger(
        &mut self,
        io: &mut impl Io,
        (channel, slope, filter, settings): (AnalogChannel, Slope, EdgeFilter, [&Settings; 2]),
        h: &Horizontal,
        waves: [Wave; 2],
        sweep: Sweep,
    ) -> Result<View, String> {
        let lane = |i: usize| Some(GroupWave { settings: *settings[i], wave: waves[i] });
        self.group_trigger(io, (channel, slope, filter), (h, Processing::Normal), [lane(0), lane(1), None, None], sweep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_fine_code_rounds_half_samples_away_from_zero() {
        let v = view_for(&Horizontal { timebase_fs: 2_000_000_000, ..FIRST_HORIZONTAL }, true).unwrap();
        assert_eq!(v.post_fine, 0);
        let half = v.dt / 2;
        for (residual, code) in
            [(-half - 1, 6), (-half, 7), (-half + 1, 7), (0, 7), (half - 1, 7), (half, 8), (half + 1, 8)]
        {
            assert_eq!(pair_fine_code(&v, residual), code, "residual {residual}");
        }
        assert_eq!(pair_fine_code(&v, -7 * v.dt - half), (-1_i32) as u32);
    }

    #[test]
    fn pair_delay_split_uses_signed_probe_terms_and_rebases_only_the_remainders() {
        // CH1 total +1.25 ns, CH4 total -1.50 ns. Split on the 1 ns grid,
        // then encode the coarse terms as +/-2 points and subtract CH1's
        // +250 ps remainder from both fine terms.
        let channel = [1_500_000, 0, 0, -1_000_000];
        let probe = [-250_000, 0, 0, -250_000];
        assert_eq!(pair_delays(PairInputs::Ch1Ch4, SingleChannel::Ch1, channel, probe), (0x00f2_00ee, [0, -750_000]));
        // CH4 as master changes the sums to +1.50 ns and -1.25 ns.
        assert_eq!(pair_delays(PairInputs::Ch1Ch4, SingleChannel::Ch4, channel, probe), (0x00f2_00ee, [750_000, 0]));
    }
}
