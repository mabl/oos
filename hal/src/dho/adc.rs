// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! ADC channel mode (which channels share the 8 interleaved ADC cores): input mode, reference, per-core gain/offset,
//! sample-clock delays and SPU fine gain from the unit's cal_adc.hex. Port of `tools/adcmodel.py`
//! (docs/protocols/adc-mode.md). The ADC words go to FPGA 0x1034 (bit 24 start, 22:16 ADC register, 15:0 data);
//! several ADC registers are write-only and kept as shadows, so modes must be applied in order from the state after boot.

/// One FPGA write with the sleeps before and after (microseconds).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wr {
    pub pre_us: u32,
    pub reg: u32,
    pub val: u32,
    pub post_us: u32,
}

/// ADC mode of a channel mask: 0..3 one channel, 4..9 pairs, 10 = 3 or 4 channels.
pub fn mode_of_mask(mask: u32) -> Option<usize> {
    const M: [i8; 16] = [-1, 0, 1, 4, 2, 5, 7, 10, 3, 6, 8, 10, 9, 10, 10, 10];
    let m = M[(mask & 0xf) as usize];
    (m >= 0).then_some(m as usize)
}

/// Channel pair (i, j) of modes 0..9 for the SPU fine gain.
const FINE_PAIR: [(usize, usize); 10] =
    [(0, 0), (1, 1), (2, 2), (3, 3), (0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)];
/// Input-mode shadows (SWONP1, SWONP2) per mode; reg 0x54 data = SWONP1 ^ 0x1041, reg 0x55 data = SWONP2 ^ 4.
const SWONP: [(u16, u16); 11] = [
    (0x8421, 0),
    (0x0842, 1),
    (0x2108, 4),
    (0x1084, 2),
    (0x0821, 1),
    (0x2021, 4),
    (0x1021, 2),
    (0x2042, 4),
    (0x1042, 2),
    (0x1108, 2),
    (0x1041, 4),
];
const REC: usize = 0x68;
const FINE: usize = 0x478;
pub(crate) const PAYLOAD_LEN: usize = 0x738;

/// Payload of a /rigol/data cal_*.hex container (20-byte header, u32 length, u32 crc32, payload), length checked.
pub fn container(d: &[u8]) -> Option<&[u8]> {
    let ln = u32::from_le_bytes(crate::try_bytes_at(d, 20)?) as usize;
    d.get(28..28 + ln)
}

pub struct CalAdc {
    p: Vec<u8>,
}

impl CalAdc {
    pub fn from_file_bytes(d: &[u8]) -> Option<CalAdc> {
        Self::from_payload_bytes(container(d)?)
    }

    fn from_payload_bytes(p: &[u8]) -> Option<CalAdc> {
        (p.len() == PAYLOAD_LEN).then(|| CalAdc { p: p.to_vec() })
    }
    /// The first valid cal_adc.hex (`calfile::check`, `calfile::current_in`): the copy of the selected set of
    /// `calfile::OOS_CAL_DIR` alone (no fallback); else OOS's flat file, then `dir`, then `dir/default`.
    pub fn load(dir: &str) -> std::io::Result<CalAdc> {
        Self::load_from(&crate::dho::calfile::own_dir(crate::dho::calfile::OOS_CAL_DIR), dir)
    }

    /// `load` with OOS's own folder `own` (`calfile::selection(..).dir`).
    pub fn load_from(own: &str, dir: &str) -> std::io::Result<CalAdc> {
        crate::dho::calfile::current_in("cal_adc.hex", own, dir)
            .and_then(|(bytes, _)| Self::from_payload_bytes(crate::dho::calfile::parse(&bytes).ok()?))
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "cal_adc.hex: no valid copy"))
    }
    /// The 0x738-byte payload (for the self-cal, which edits a copy and saves it with `calfile`).
    pub fn payload(&self) -> &[u8] {
        &self.p
    }
    /// A copy (the ADC writes of a mode change read the payload while the calibration edits its own).
    pub fn clone_payload(&self) -> CalAdc {
        CalAdc { p: self.p.clone() }
    }
    pub fn from_payload(p: Vec<u8>) -> Option<CalAdc> {
        (p.len() == PAYLOAD_LEN).then_some(CalAdc { p })
    }
    /// Payload offsets (self-cal.md 14.9): offsets of core n in mode m, gain of core n for channel c, fine code of
    /// slot k for channel c.
    pub fn off_at(mode: usize, core: usize) -> usize {
        mode * REC + 2 * core
    }
    pub fn gain_at(ch: usize, core: usize) -> usize {
        ch * REC + 0x20 + 2 * core
    }
    pub fn fine_at(ch: usize, slot: usize) -> usize {
        FINE + 64 * ch + 4 * slot
    }
    /// The eight core offsets stored for ADC mode `mode`.
    pub fn offsets(&self, mode: usize) -> [i32; 8] {
        std::array::from_fn(|n| self.s16(CalAdc::off_at(mode, n)))
    }
    pub fn set_offsets(&mut self, mode: usize, o: &[i32; 8]) {
        for (n, &v) in o.iter().enumerate() {
            self.set16(CalAdc::off_at(mode, n), v);
        }
    }
    pub fn get16(&self, o: usize) -> i32 {
        self.s16(o)
    }
    pub fn set16(&mut self, o: usize, v: i32) {
        self.p[o..o + 2].copy_from_slice(&(v as i16).to_le_bytes());
    }
    pub fn set32(&mut self, o: usize, v: i32) {
        self.p[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn s16(&self, o: usize) -> i32 {
        i16::from_le_bytes(crate::bytes_at(&self.p, o)) as i32
    }
    fn gain_src(&self, mode: usize, core: usize) -> usize {
        let ch = if mode <= 3 {
            mode
        } else if mode == 10 {
            core % 4
        } else {
            let (lo, hi) = FINE_PAIR[mode];
            if core.is_multiple_of(2) {
                lo
            } else {
                hi
            }
        };
        if mode == 9 && (core == 3 || core == 7) {
            return 4 * REC + 0x20 + 2 * core; // vendor quirk: record 4 instead of record 3
        }
        ch * REC + 0x20 + 2 * core
    }
    fn fine(&self, mode: usize) -> u32 {
        let buf: Vec<i32> = if mode < 10 {
            let (i, j) = FINE_PAIR[mode];
            (0..16)
                .map(|k| i32::from_le_bytes(crate::bytes_at(&self.p, FINE + 64 * if k < 8 { i } else { j } + 4 * k)))
                .collect()
        } else {
            (0..16).map(|k| i32::from_le_bytes(crate::bytes_at(&self.p, FINE + 64 * (k / 4) + 4 * k))).collect()
        };
        buf.iter().enumerate().fold(0, |v, (k, &f)| v | ((f as u32 & 3) << (2 * k)))
    }
}

/// Shadows of the write-only ADC registers.
pub struct Adc {
    r01: u16,
    r04: u16,
    r05: u16,
    r09: u16,
    gain: [u16; 8],
    off: [u16; 8],
    swonp: (u16, u16),
}

impl Default for Adc {
    /// Start values.
    fn default() -> Adc {
        Adc { r01: 0, r04: 0x8000, r05: 0, r09: 0x5020, gain: [2; 8], off: [0; 8], swonp: SWONP[0] }
    }
}

fn spi(w: &mut Vec<Wr>, pre: u32, addr: u32, data: u16, post: u32) {
    w.push(Wr { pre_us: pre, reg: 0x1034, val: 0x0100_0000 | (addr & 0x7f) << 16 | data as u32, post_us: post });
}

impl Adc {
    /// Input mode words of a mode.
    fn input_mode(&mut self, w: &mut Vec<Wr>, mode: usize) {
        self.swonp = SWONP[mode];
        spi(w, 100, 0x54, self.swonp.0 ^ 0x1041, 0);
        spi(w, 100, 0x55, self.swonp.1 ^ 0x0004, 100);
    }

    /// ADC parameters of `mode` (the words for ADC 1 only update shadows).
    pub fn parameter(&mut self, cal: &CalAdc, mode: usize) -> Vec<Wr> {
        let mut w = Vec::new();
        let (v0, v1) = (cal.s16(0x48), cal.s16(0x4a));
        self.r09 = (self.r09 & 0xffc0) | (v0 as u16 & 0x3f);
        spi(&mut w, 100, 0x09, self.r09 ^ 0x2720, 100);
        self.r09 = (self.r09 & 0xffc0) | (v1 as u16 & 0x3f);
        w.push(Wr { pre_us: 0, reg: 0x1058, val: cal.fine(mode), post_us: 0 });
        let order: [[usize; 2]; 4] =
            if mode <= 3 || mode == 10 { [[0, 4], [1, 5], [2, 6], [3, 7]] } else { [[0, 4], [2, 6], [1, 5], [3, 7]] };
        for pair in order {
            for core in pair {
                let g = cal.s16(cal.gain_src(mode, core));
                if (-64..=63).contains(&g) {
                    self.gain[core] = (self.gain[core] & 0xff80) | (g as u16 & 0x7f);
                    spi(&mut w, 0, 0x15 + 8 * core as u32, self.gain[core], 80);
                }
            }
            for core in pair {
                let g1 = cal.s16(cal.gain_src(mode, core) + 0x10);
                if (-64..=63).contains(&g1) {
                    self.gain[core] = (self.gain[core] & 0xff80) | (g1 as u16 & 0x7f);
                }
            }
        }
        for core in 0..8 {
            let o = cal.s16(mode * REC + 2 * core);
            if (-1024..=1023).contains(&o) {
                self.off[core] = (self.off[core] & 0xf800) | (o as u16 & 0x7ff);
                spi(&mut w, 100, 0x14 + 8 * core as u32, self.off[core], 100);
            }
        }
        for core in 0..8 {
            let o1 = cal.s16(mode * REC + 2 * core + 0x10);
            if (-1024..=1023).contains(&o1) {
                self.off[core] = (self.off[core] & 0xf800) | (o1 as u16 & 0x7ff);
            }
        }
        for i in 0..4 {
            let d = cal.s16((if mode <= 3 { mode } else { 0 }) * REC + 0x40 + 2 * i) as u16 & 0xff;
            let s = if i < 2 { &mut self.r04 } else { &mut self.r05 };
            *s = if i % 2 == 0 { (*s & 0xff00) | d } else { (*s & 0x00ff) | d << 8 };
            let v = *s ^ 0x8080;
            spi(&mut w, 0, if i < 2 { 0x04 } else { 0x05 }, v, 100);
        }
        let r = if mode <= 3 { 4 + mode } else { 4 };
        let (a, b) = (cal.s16(r * REC + 0x42), cal.s16(r * REC + 0x40));
        self.r01 = (self.r01 & 0xe000) | (a as u16 & 7) << 10 | (b as u16 & 0x3ff);
        spi(&mut w, 0, 0x01, self.r01, 100);
        w
    }

    /// Input mode + parameters, for a change of the channel set.
    pub fn channel_mode(&mut self, cal: &CalAdc, mode: usize) -> Vec<Wr> {
        let mut w = Vec::new();
        self.input_mode(&mut w, mode);
        w.extend(self.parameter(cal, mode));
        w
    }

    /// Core gain register 0x15 + 8n (7-bit signed, -64..63).
    pub fn core_gain(&mut self, core: usize, g: i32) -> Vec<Wr> {
        let mut w = Vec::new();
        if (-64..=63).contains(&g) {
            self.gain[core] = (self.gain[core] & 0xff80) | (g as u16 & 0x7f);
            spi(&mut w, 0, 0x15 + 8 * core as u32, self.gain[core], 80);
        }
        w
    }

    /// The 0x1034 word that writes core offset `o` (steps) to core `core` (register 0x14 + 8n), with the other bits of
    /// the register 0 as every OOS and stock write has them. Err outside 0..7 / -1024..1023.
    pub fn core_offset_word(core: usize, o: i32) -> Result<u32, String> {
        if core > 7 || !(-1024..=1023).contains(&o) {
            return Err(format!("core 0..7 and offset -1024..1023 steps, not {} / {}", core, o));
        }
        let w = Adc::default().core_offset(core, o);
        Ok(w[0].val)
    }

    /// Core offset register 0x14 + 8n (11-bit signed, -1024..1023; others not written).
    pub fn core_offset(&mut self, core: usize, o: i32) -> Vec<Wr> {
        let mut w = Vec::new();
        if (-1024..=1023).contains(&o) {
            self.off[core] = (self.off[core] & 0xf800) | (o as u16 & 0x7ff);
            spi(&mut w, 100, 0x14 + 8 * core as u32, self.off[core], 100);
        }
        w
    }

    /// Rewrite the input mode from the shadows (after a band-limit change).
    pub fn onoff(&self) -> Vec<Wr> {
        let mut w = Vec::new();
        spi(&mut w, 100, 0x54, self.swonp.0 ^ 0x1041, 0);
        spi(&mut w, 100, 0x55, self.swonp.1 ^ 0x0004, 100);
        w
    }
}

/// Read-path gain per enabled channel (x1 or x2): the 0x105c values written, in
/// channel order. `sh` = the current 0x105c shadow (0x5555 = all x1).
pub fn wpu_gain(mask: u32, gains: [u32; 4], mut sh: u32) -> Vec<(usize, u32)> {
    let r = crate::dho::hz::ratio(mask);
    let mut out = Vec::new();
    for ch in 0..4 {
        if mask >> ch & 1 == 0 {
            continue;
        }
        let g = gains[ch] & 3;
        if r == 1 {
            sh = (0..8).fold(0, |s, k| s | g << (2 * k));
        } else if r == 2 {
            let lower = (0..ch).all(|c| mask >> c & 1 == 0);
            let byte = g * 0x55;
            sh = if lower { (sh & 0xff00) | byte } else { (sh & 0x00ff) | byte << 8 };
        } else {
            let f: [u32; 2] = [[0, 2], [1, 3], [4, 6], [5, 7]][ch];
            for k in f {
                sh = (sh & !(3 << (2 * k))) | g << (2 * k);
            }
        }
        out.push((ch, sh & 0xffff));
    }
    out
}

/// ADC core averages (self-cal.md 2.4): starts the FPGA ADC measure unit (0x1040, averaging exponent 15,
/// start = bit 31), polls done (bit 30) every 10 ms up to 5 times, then reads the mean code of every core (0x1040[11:8]
/// = core, 0x1044; 0xeeeeeeee = not ready, read again once). The values are raw ADC codes before the read-path gain
/// (unit 2026-11-03: ~6970 codes per volt at 1 V/div, x1.077 digital gain = the 7500 codes per division shown).
pub fn measure(bus: &mut dyn crate::dho::bus::Bus, sleep_ms: &mut dyn FnMut(u32)) -> Option<[f64; 8]> {
    let cfg = (bus.rd(0x1040) & 0x77ff_f0e0) | 15;
    bus.wr(0x1040, cfg);
    bus.wr(0x1040, cfg | 0x8000_0000);
    let mut done = false;
    for _ in 0..5 {
        sleep_ms(10);
        if bus.rd(0x1040) & 0x4000_0000 != 0 {
            done = true;
            break;
        }
    }
    if !done {
        return None;
    }
    let sh = bus.rd(0x1040);
    let mut out = [0.0; 8];
    for (k, v) in out.iter_mut().enumerate() {
        bus.wr(0x1040, (sh & !0xf00) | (k as u32) << 8);
        let mut a = bus.rd(0x1044);
        if a == 0xeeee_eeee {
            sleep_ms(1);
            a = bus.rd(0x1044);
        }
        if a == 0xeeee_eeee {
            return None;
        }
        *v = (a & 0xffff) as f64;
    }
    Some(out)
}

#[cfg(test)]
#[cfg(oos_board = "dho")]
mod tests {
    use super::*;
    use crate::dho::calfile;
    use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf};

    struct CalCopies(PathBuf);

    impl CalCopies {
        fn new(case: &str) -> Self {
            let root = std::env::temp_dir().join(format!("oos-adc-{case}-{}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            let copies = Self(root);
            fs::create_dir(copies.0.join("own")).unwrap();
            fs::create_dir_all(copies.0.join("factory/default")).unwrap();
            copies
        }

        fn write(&self, dir: &str, bytes: &[u8]) {
            fs::write(self.0.join(dir).join("cal_adc.hex"), bytes).unwrap();
        }

        fn load(&self) -> std::io::Result<CalAdc> {
            CalAdc::load_from(self.0.join("own").to_str().unwrap(), self.0.join("factory").to_str().unwrap())
        }
    }

    impl Drop for CalCopies {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn runtime_calibration_skips_wrong_size_and_preserves_priority() {
        let copies = CalCopies::new("fallback");
        let stamp = (2026, 1, 1, 0, 0, 0);
        let wrong_size = [0; PAYLOAD_LEN - 1];
        let rejected = calfile::build(&wrong_size, stamp);
        assert_eq!(calfile::parse(&rejected), Ok(wrong_size.as_slice()));
        copies.write("own", &rejected);
        let factory = [1; PAYLOAD_LEN];
        let default = [2; PAYLOAD_LEN];
        copies.write("factory", &calfile::build(&factory, stamp));
        copies.write("factory/default", &calfile::build(&default, stamp));

        assert_eq!(
            copies.load().expect("a wrong-size copy must not hide valid factory calibration").payload(),
            &factory,
        );
        copies.write("factory", &rejected);
        assert_eq!(copies.load().unwrap().payload(), &default);

        let own = [3; PAYLOAD_LEN];
        copies.write("factory", &calfile::build(&factory, stamp));
        copies.write("own", &calfile::build(&own, stamp));
        assert_eq!(copies.load().unwrap().payload(), &own);
    }

    #[test]
    fn runtime_calibration_errors_when_all_copies_are_invalid() {
        let copies = CalCopies::new("invalid");
        let stamp = (2026, 1, 1, 0, 0, 0);
        let mut bad_crc = calfile::build(&[0; PAYLOAD_LEN], stamp);
        *bad_crc.last_mut().unwrap() ^= 1;
        copies.write("own", &bad_crc);
        copies.write("factory", &calfile::build(&[0; PAYLOAD_LEN - 1], stamp));
        copies.write("factory/default", &calfile::build(&[0; PAYLOAD_LEN + 1], stamp));

        assert!(copies.load().is_err());
    }

    /// The container length and `s16` read through `try_bytes_at`/`bytes_at` as the old readers did, at every offset of
    /// a real-sized payload and of short ones: the same value, `None` and a panic at the same places.
    #[test]
    fn readers_match_the_old_ones() {
        fn old_container(d: &[u8]) -> Option<&[u8]> {
            let ln = u32::from_le_bytes(d.get(20..24)?.try_into().ok()?) as usize;
            d.get(28..28 + ln)
        }
        let old_s16 = |p: &[u8], o: usize| i16::from_le_bytes([p[o], p[o + 1]]) as i32;
        for n in [0usize, 1, 2, 3, 20, 23, 24, 28, 0x738 - 1, 0x738, 0x738 + 28] {
            let mut p: Vec<u8> = (0..n).map(|i| (i * 167 + 13) as u8).collect();
            if n >= 24 {
                p[20..24].copy_from_slice(&(n.saturating_sub(28) as u32).to_le_bytes());
            }
            for k in 0..=p.len() {
                assert_eq!(container(&p[..k]), old_container(&p[..k]), "container of {} bytes", k);
            }
            let c = CalAdc { p: p.clone() };
            for o in 0..n + 3 {
                let new = std::panic::catch_unwind(|| c.s16(o)).ok();
                assert_eq!(new, std::panic::catch_unwind(|| old_s16(&p, o)).ok(), "s16 at {} of {}", o, n);
                assert_eq!(new.is_some(), o + 2 <= n);
            }
        }
    }

    #[test]
    fn core_offset_words() {
        assert_eq!(Adc::core_offset_word(0, 5), Ok(0x0114_0005));
        assert_eq!(Adc::core_offset_word(7, -1), Ok(0x014c_07ff));
        assert!(Adc::core_offset_word(8, 0).is_err() && Adc::core_offset_word(0, 1024).is_err());
    }

    #[test]
    fn mode_offsets_round_trip() {
        let mut c = CalAdc::from_payload(vec![0; 0x738]).unwrap();
        let o = [3, -2, 0, 1023, -1024, 7, -7, 1];
        c.set_offsets(5, &o);
        assert_eq!((c.offsets(5), c.offsets(4)), (o, [0; 8]));
        assert_eq!(c.get16(CalAdc::off_at(5, 3)), 1023);
    }

    #[test]
    fn modes_and_input_words() {
        assert_eq!(mode_of_mask(1), Some(0));
        assert_eq!(mode_of_mask(0xc), Some(9));
        assert_eq!(mode_of_mask(7), Some(10));
        assert_eq!(mode_of_mask(0), None);
        // the input-mode words agree with the table of horizontal-config.md (hal::dho::afe::adc_mode_words)
        for mask in 1..16 {
            let mut a = Adc::default();
            let mut w = Vec::new();
            a.input_mode(&mut w, mode_of_mask(mask).unwrap());
            assert_eq!([w[0].val, w[1].val], crate::dho::afe::adc_mode_words(mask), "mask {:#x}", mask);
        }
    }

    /// Identical to tools/adcmodel.py (testdata/adc_expected.txt) for boot, 1 -> 3 -> f -> c -> 1, input mode restore.
    /// Needs the unit's cal_adc.hex (device data, not in the tree); skipped when missing.
    #[test]
    fn matches_adcmodel() {
        let Ok(cal) = CalAdc::load(&crate::dho::calfile::test_dir(false)) else {
            eprintln!("cal_adc.hex not found, skipped");
            return;
        };
        let fmt = |w: &[Wr]| {
            w.iter().map(|x| format!("{} {:#x} {:#x} {}", x.pre_us, x.reg, x.val, x.post_us)).collect::<Vec<_>>()
        };
        let mut got = vec!["== boot".to_string()];
        let mut adc = Adc::default();
        got.extend(fmt(&adc.parameter(&cal, 0)));
        for m in [0x3, 0xf, 0xc, 0x1] {
            got.push(format!("== {:#x}", m));
            got.extend(fmt(&adc.channel_mode(&cal, mode_of_mask(m).unwrap())));
            got.push(format!(
                "-- wpu {}",
                wpu_gain(m, [1; 4], 0x5555)
                    .iter()
                    .map(|(c, v)| format!("{}:{:#x}", c, v))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
        got.push("== onoff".into());
        got.extend(fmt(&adc.onoff()));
        let want: Vec<&str> = include_str!("../../testdata/adc_expected.txt").lines().collect();
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g, w);
        }
    }
}
