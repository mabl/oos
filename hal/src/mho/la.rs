// SPDX-License-Identifier: GPL-2.0-or-later

//! Host checks for the logic analyser (docs/protocols/mho-acquisition.md section 9.4).

use super::calfiles;

mod normal;
mod packed;

struct Thresholds {
    low_zero: u32,
    high_zero: u32,
}

impl Thresholds {
    // Exclude constant comparator outputs before any narrowing.
    const VARIABLE: std::ops::RangeInclusive<u32> = 1..=0x3fff;

    fn from_stream(bytes: &[u8]) -> Result<Self, String> {
        let file = calfiles::FILES.iter().find(|f| f.name == "cal_la.hex").expect("known threshold stream");
        let payload = calfiles::check(file, bytes).map_err(|e| e.to_string())?.payload;
        let low_zero = u32::from_le_bytes(crate::bytes_at(payload, 0));
        let high_zero = u32::from_le_bytes(crate::bytes_at(payload, 4));
        if !Self::VARIABLE.contains(&low_zero) || !Self::VARIABLE.contains(&high_zero) {
            return Err("invalid logic analyser zero code".into());
        }
        Ok(Self { low_zero, high_zero })
    }

    /// Both groups in one word: D0-D7 below D8-D15.
    fn word(&self, low_nv: i64, high_nv: i64) -> Option<u32> {
        fn code(nv: i64, zero: u32, slope: f64) -> Option<u32> {
            if nv.unsigned_abs() > 15_000_000_000 {
                return None;
            }
            // Both the conversion of the request and the product round to binary32.
            let volts = nv as f32 * 1e-9_f32;
            // The unsigned cast truncates. Negative results become zero, which the guard rejects.
            let value = (f64::from(volts) * slope + f64::from(zero)) as u32;
            Thresholds::VARIABLE.contains(&value).then_some(value)
        }
        let low = code(low_nv, self.low_zero, 166.0)?;
        let high = code(high_nv, self.high_zero, 168.0)?;
        Some(low | high << 16)
    }
}

mod tests {
    use super::*;
    use crate::dho::calfile::build;

    fn stream(low: u32, high: u32) -> Vec<u8> {
        build(&[low.to_le_bytes(), high.to_le_bytes()].concat(), (2026, 1, 1, 0, 0, 0))
    }

    #[test]
    fn both_zero_codes_require_the_checked_eight_byte_payload() {
        let valid = stream(5000, 6000);
        for size in 0..valid.len() {
            assert!(Thresholds::from_stream(&valid[..size]).is_err());
        }
        for byte in [4, 8, valid.len() - 1] {
            let mut bad = valid.clone();
            bad[byte] ^= 1;
            assert!(Thresholds::from_stream(&bad).is_err());
        }
        assert!(Thresholds::from_stream(&build(&[1; 12], (2026, 1, 1, 0, 0, 0))).is_err());
        for bad in [0, 0x4000, 0x1_0001, u32::MAX] {
            assert!(Thresholds::from_stream(&stream(bad, 5000)).is_err());
            assert!(Thresholds::from_stream(&stream(6000, bad)).is_err());
        }
    }

    #[test]
    fn independent_groups_round_volts_before_scaling_and_truncate_after_adding_zero() {
        let t = Thresholds::from_stream(&stream(5000, 6000)).unwrap();
        for (lo, hi, low_code, high_code) in [
            (0, 0, 5000, 6000),
            (1_400_000_000, 0, 5232, 6000),
            (0, -1_400_000_000, 5000, 5764),
            (-15_000_000_000, 15_000_000_000, 2510, 8520),
            (15_000_000_000, -15_000_000_000, 7490, 3480),
            // Just above 2/166 and 5/168 V. The binary32 products fall below those boundaries;
            // converting in binary64 or adding the zero in binary32 would give 5002 and 6005.
            (12_048_193, 29_761_905, 5001, 6004),
            (999_999_999, -500_000_001, 5166, 5916),
        ] {
            assert_eq!(t.word(lo, hi), Some(high_code * 65536 + low_code));
        }
    }

    #[test]
    fn invalid_requests_and_constant_outputs_reject_the_whole_word() {
        let t = Thresholds::from_stream(&stream(5000, 6000)).unwrap();
        for bad in [i64::MIN, -15_000_000_001, 15_000_000_001, i64::MAX] {
            assert_eq!(t.word(bad, 0), None);
            assert_eq!(t.word(0, bad), None);
        }
        let ends = Thresholds::from_stream(&stream(1, 16383)).unwrap();
        assert_eq!(ends.word(0, 0), Some(0x3fff_0001));
        assert_eq!(ends.word(-1, 0), None);
        assert_eq!(ends.word(0, 10_000_000), None);
        let reversed = Thresholds::from_stream(&stream(16383, 1)).unwrap();
        assert_eq!(reversed.word(10_000_000, 0), None);
        assert_eq!(reversed.word(0, -15_000_000_000), None);
    }
}
