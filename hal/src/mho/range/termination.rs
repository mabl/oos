// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Host calculations for a DC input at 50 ohm. All payloads here are synthetic.
//! Nothing here admits an impedance, bandwidth or sample rate on the instrument.

use super::*;
use crate::mho::first_frame as ff;

mod words;

const MAX_NV: i64 = 1_000_000_000;

struct Payloads {
    vertical: Vec<u8>,
    lsb: Vec<u8>,
    zero: Vec<u8>,
}

#[derive(Debug, PartialEq)]
struct Low {
    selection: calfiles::Selection,
    record: Rec,
    zero: [u16; 5],
    dac: u16,
    wave: Wpu,
}

impl Payloads {
    /// Scale and offset at the connector. As for 1 MOhm, Fine uses the covering gain
    /// for the whole capture, including the DAC. Keep the common 1 mV/div floor.
    fn low(&self, ch: usize, model: u32, band: Band, scale: i64, offset: i64) -> Option<Low> {
        if !(SCALE_MIN_NV..=MAX_NV).contains(&scale) || !matches!(model, 12 | 14 | 17 | 18) {
            return None;
        }
        let selector = if band == Band::Limit20 { 2 } else { model };
        let selection = calfiles::select(selector, true, ch, scale)?;
        let record = calfiles::record(&self.vertical, &selection)?;
        let [input, vga, att, sga, sgar, mux, muxr, _] = record.g;
        let (group, limit) = match (input, vga) {
            (0, 0) => (0, MAX_NV),
            (0, 1) => (0x14, MAX_NV),
            (1, 2) => (0x28, 4 * MAX_NV),
            _ => return None,
        };
        // The last mode selection (SGA) must agree with the input and VGA.
        if record.key != selection.key_nv
            || !(0..=7).contains(&mux)
            || [att, sga, sgar, muxr].iter().any(|v| !(0..=3).contains(v))
            || (sga >= 2) != (input == 0)
            || !(-limit..=limit).contains(&offset)
        {
            return None;
        }
        check_wave_gain(record.gain, Coupling::Dc).ok()?;
        let lsb = calfiles::lsb(&self.lsb, true, ch, input as usize)?;
        // OffsetDac::check uses the 1 MOhm limits. Check both 50 ohm endpoints before rounding.
        let inside = |nv: i64| (0.0..=65535.0).contains(&(f64::from(record.zero) - nv as f64 / 1e9 / lsb));
        if !lsb.is_finite() || lsb == 0.0 || !inside(-limit) || !inside(limit) {
            return None;
        }
        let mut zero = [0; 5];
        for (i, word) in zero.iter_mut().enumerate() {
            let at = ch * zero::BLOCK + group + i * 4;
            let value = u32::from_le_bytes(crate::try_bytes_at(&self.zero, at)?);
            if value > if i == 0 { 0x1ff } else { 0x7f } {
                return None;
            }
            *word = value as u16;
        }
        let dac = ff::offset_dac(record.key, record.key, offset, record.zero, lsb);
        Some(Low { selection, record, zero, dac, wave: wpu(record.gain) })
    }
}

// Each channel, bank and zero group has a different marker. Only the requested scale is populated.
fn synthetic(scale: i64, input: i32, vga: i32) -> Payloads {
    let mut vertical = vec![0; calfiles::BANKS * calfiles::CHANNELS * calfiles::SLOTS * calfiles::RECORD];
    let mut lsb = vec![0; 0xc0];
    let mut zero = vec![0; 4 * zero::BLOCK];
    let slot = calfiles::slot(scale).unwrap();
    let key = crate::dho::afe::scale_ladder()[slot];
    for ch in 0..4 {
        for bank in 5..10 {
            let at = calfiles::vertical_offset(bank, ch, slot).unwrap();
            let r = &mut vertical[at..at + calfiles::RECORD];
            r[..8].copy_from_slice(&key.to_le_bytes());
            let sga = if input == 0 { 2 } else { 1 };
            for (i, v) in [input, vga, 2, sga, 1, 5, 2].into_iter().enumerate() {
                r[8 + 4 * i..12 + 4 * i].copy_from_slice(&v.to_le_bytes());
            }
            let gain = 1.5 + 0.25 * ch as f64;
            r[40..48].copy_from_slice(&gain.to_le_bytes());
            r[48..52].copy_from_slice(&(30000 + bank as i32).to_le_bytes());
        }
        for g in 0..2 {
            let at = 0x80 + 16 * ch + 8 * g;
            let coefficient = 2f64.powi(ch as i32 + g as i32 - 11);
            lsb[at..at + 8].copy_from_slice(&coefficient.to_le_bytes());
        }
        for i in 0..15 {
            let at = zero::BLOCK * ch + 4 * i;
            let value = (ch * 16 + i + 1) as u32 + if i % 5 == 0 { 0x180 } else { 0 };
            zero[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    Payloads { vertical, lsb, zero }
}

#[test]
fn each_low_range_uses_its_own_offset_limits_zero_group_and_gain() {
    for (input, vga, group, limit) in [(0, 0, 0, MAX_NV), (0, 1, 5, MAX_NV), (1, 2, 10, 4 * MAX_NV)] {
        let p = synthetic(51_000_000, input, vga);
        for ch in 0..4 {
            for (model, band, bank) in [
                (17, Band::Limit20, 5),
                (12, Band::Full, 7),
                (14, Band::Full, 8),
                (17, Band::Full, 9),
                (18, Band::Full, 9),
            ] {
                let at = |s, o| p.low(ch, model, band, s, o);
                for offset in [-limit, 0, limit] {
                    let a = at(50_650_000, offset).unwrap();
                    assert_eq!(a, at(51_000_000, offset).unwrap());
                    assert_eq!((a.selection.channel, a.selection.bank, a.record.key), (ch, bank, 51_000_000));
                    let n = 16 * ch as u16 + group + 1;
                    assert_eq!(a.zero, [0x180 + n, n + 1, n + 2, n + 3, n + 4]);
                    let counts = offset / MAX_NV * (2048 >> (ch + input as usize));
                    assert_eq!(a.dac as i64, 30000 + bank as i64 - counts);
                    assert_eq!(a.wave.code, [1, 1, 2, 2][ch]);
                    assert_eq!(a.wave.gain_word, [1536, 1792, 1024, 1152][ch]);
                    assert_eq!(a.wave.offset_word as i32, [-16384, -24576, 0, -4096][ch]);
                }
                for o in [-limit - 1, limit + 1, i64::MIN] {
                    assert!(at(51_000_000, o).is_none());
                }
            }
        }
    }
}

#[test]
fn low_rejects_bad_records_and_out_of_range_requests_before_planning() {
    let mut p = synthetic(MAX_NV, 1, 2);
    let select = |p: &Payloads| p.low(0, 17, Band::Limit20, MAX_NV, 0);
    assert_eq!(select(&p).unwrap().selection.slot, 640);
    assert!(p.low(0, 17, Band::Limit20, MAX_NV + 1, 0).is_none());
    assert!(p.low(4, 17, Band::Limit20, MAX_NV, 0).is_none());
    assert!(p.low(0, 0, Band::Limit20, MAX_NV, 0).is_none());
    let at = calfiles::vertical_offset(5, 0, 640).unwrap();
    for (i, bad) in [(0, 1), (8, 2), (12, 0), (16, -1), (20, 3), (24, 4), (28, 8), (32, 4), (48, 65535i32)] {
        let old = p.vertical[at + i..at + i + 4].to_vec();
        p.vertical[at + i..at + i + 4].copy_from_slice(&bad.to_le_bytes());
        assert!(select(&p).is_none(), "field {i}");
        p.vertical[at + i..at + i + 4].copy_from_slice(&old);
    }
    for gain in [f64::NAN, 0.0, -1.0, 0.0001, 1017.0] {
        p.vertical[at + 40..at + 48].copy_from_slice(&gain.to_le_bytes());
        assert!(select(&p).is_none());
    }
    p.vertical[at + 40..at + 48].copy_from_slice(&1.5f64.to_le_bytes());
    for lsb in [f64::INFINITY, f64::NAN, 0.0, 1e-8, -1e-8] {
        p.lsb[0x88..0x90].copy_from_slice(&lsb.to_le_bytes());
        assert!(select(&p).is_none());
    }
    p.lsb[0x88..0x90].copy_from_slice(&(-0.001f64).to_le_bytes());
    assert_eq!(p.low(0, 17, Band::Limit20, MAX_NV, MAX_NV).unwrap().dac, 31005);
    p.zero[0x29] = 2;
    assert!(select(&p).is_none());
    p.zero[0x29] = 1;
    assert!(select(&p).is_some());
    p.zero.truncate(0x3b);
    assert!(select(&p).is_none());
    let p = synthetic(SCALE_MIN_NV, 0, 0);
    assert!(p.low(0, 17, Band::Limit20, SCALE_MIN_NV, 0).is_some());
    assert!(p.low(0, 17, Band::Limit20, SCALE_MIN_NV - 1, 0).is_none());
}

#[test]
fn effective_gain_sets_the_edge_pair_and_the_counters_shared_a_word() {
    let scale = 10_000_000;
    let p = synthetic(scale, 0, 1);
    let settings = ff::Settings {
        vertical: Vertical { scale_nv: scale, band: Band::Limit20, ..FIRST },
        sweep: ff::Sweep::Normal,
        offset_nv: 2_000_000,
        level_nv: 8_000_000,
    };
    // One division above centre, with 0.3 division hysteresis. Raw gains 2 and
    // 2.25 use the second ADC gain code and halve the comparator divisor.
    let codes = [(3500, 5000, 6500), (3000, 4285, 5571), (5250, 7500, 9750), (4666, 6666, 8666)];
    for (ch, (lo, mid, hi)) in codes.into_iter().enumerate() {
        let low = p.low(ch, 17, Band::Limit20, scale, settings.offset_nv).unwrap();
        let levels = ff::EdgeFilter::default().levels(&settings, low.wave.effective);
        assert!(!levels.clipped());
        let a = ((32768 + lo) << 16) | (32768 + mid);
        let b = ((32768 + mid) << 16) | (32768 + hi);
        assert_eq!(levels.words(), (a, b));
    }
    let low = p.low(2, 17, Band::Limit20, scale, settings.offset_nv).unwrap();
    for (sign, word, clip) in [(-1i64, 1, ff::LevelClip::Low), (1, 65534, ff::LevelClip::High)] {
        let at = |centre: i64| {
            let s = ff::Settings { level_nv: sign * centre - settings.offset_nv, ..settings };
            ff::EdgeFilter::default().levels(&s, low.wave.effective)
        };
        let edge = at(42_000_000);
        let end = ff::LevelCode { word, clip: Some(clip) };
        assert_eq!(if sign < 0 { edge.lower } else { edge.upper }, end);
        assert_eq!(edge.centre.clip, None);
        assert_eq!(at(45_000_000).centre, end);
    }
}

#[test]
fn direct_conversion_keeps_the_captured_gain_key_and_probe_after_an_edit() {
    // Arithmetic on synthetic post-gain words only. Planned 50 ohm conversion and the
    // screen's retained RAW pages remain pending qualification.
    let p = synthetic(51_000_000, 0, 1);
    let view = ff::view(&ff::FIRST_HORIZONTAL).unwrap();
    for i in 0..4 {
        let ch = AnalogChannel::from_index(i).unwrap();
        let low = p.low(i, 17, Band::Limit20, 50_650_000, 0).unwrap();
        let mut s = ff::Settings {
            vertical: Vertical { scale_nv: low.record.key, band: Band::Limit20, ..FIRST },
            sweep: ff::Sweep::Normal,
            offset_nv: 0,
            level_nv: 0,
        };
        let saved = ff::Conversion::direct(ff::AcquisitionShape::Single(ch), view, |_| (s, 10.0));
        s.vertical.scale_nv = 100_000_000;
        assert_ne!(saved.input(i).unwrap().0, s);
        // A displacement of 1024 input codes times the Q10 gain.
        let delta = low.wave.gain_word as u16;
        let volts = saved.volts(ch, &[32768 - delta, 32768, 32768 + delta]).unwrap();
        let expected = [1536., 1792., 1024., 1152.][i] * 0.051 / 7500.0 * 10.0;
        assert_eq!(volts[1], 0.0);
        assert!((volts[0] + expected).abs() < 1e-7 && (volts[2] - expected).abs() < 1e-7);
    }
}

#[test]
fn the_dac_ratio_is_separate_from_fine_using_the_covering_key() {
    let p = synthetic(51_000_000, 0, 1);
    let low = p.low(0, 17, Band::Limit20, 50_650_000, 500_000_000).unwrap();
    assert_eq!(low.dac, 30005 - 1024);
    // Exercise the non-unity ratio separately: 500000000 * 51 / 50.65 truncates to 503455083 nV.
    let ratio = |nv| ff::offset_dac(low.record.key, 50_650_000, nv, low.record.zero, 1.0 / 2048.0);
    assert_eq!(ratio(500_000_000), 28973);
    assert_eq!(ratio(-500_000_000), 31036);
}
