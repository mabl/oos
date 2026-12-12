// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The inclusive frame indices of one acquisition or playback bank.

use std::num::NonZeroU32;

/// A nonempty range of frame indices lying wholly in one of the two banks.
///
/// `new` takes a `NonZeroU32` count. A plain `u32` must pass a checked conversion first.
///
/// ```compile_fail
/// use oos_hal::mho::first_frame::CaptureRange;
/// let count: u32 = 1;
/// let _ = CaptureRange::new(8, 0, count);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureRange {
    bank_size: NonZeroU32,
    base: u32,
    end: u32,
}

impl CaptureRange {
    pub fn new(bank_size: u32, base: u32, count: NonZeroU32) -> Result<Self, &'static str> {
        let end = base.checked_add(count.get() - 1).ok_or("invalid playback range")?;
        let bank_size = NonZeroU32::new(bank_size).ok_or("invalid playback range")?;
        let bank = base / bank_size;
        if bank >= 2 || bank != end / bank_size {
            return Err("invalid playback range");
        }
        Ok(Self { bank_size, base, end })
    }

    pub(super) fn bank_size(self) -> u32 {
        self.bank_size.get()
    }

    pub fn base(self) -> u32 {
        self.base
    }

    pub fn end(self) -> u32 {
        self.end
    }

    pub fn contains(self, index: u32) -> bool {
        (self.base..=self.end).contains(&index)
    }

    pub fn count(self) -> u32 {
        self.end - self.base + 1
    }

    /// The part actually reported readable, starting at the same base.
    pub fn prefix(self, count: u32) -> Result<Self, &'static str> {
        if count == 0 || count > self.count() {
            return Err("invalid playback range");
        }
        Ok(Self { end: self.base + (count - 1), ..self })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_must_pass_nonzero_conversion() {
        assert!(NonZeroU32::new(0).is_none());
        let count = NonZeroU32::new(1).unwrap();
        let range = CaptureRange::new(8, 0, count).unwrap();
        assert_eq!(range.count(), count.get());
    }

    #[test]
    fn inclusive_end_must_stay_in_one_bank_and_fit_the_register() {
        let range = |cap, base, n| CaptureRange::new(cap, base, NonZeroU32::new(n).unwrap());
        let last = range(16, 16, 16).unwrap();
        assert_eq!((last.base(), last.end(), last.count()), (16, 31, 16));
        assert!(last.contains(31));
        assert!(!last.contains(32));
        assert_eq!(last.prefix(1), range(16, 16, 1));
        assert!(last.prefix(0).is_err());
        assert!(last.prefix(17).is_err());
        assert!(range(16, 15, 2).is_err());
        assert!(range(16, 31, 2).is_err());
        assert!(range(16, 32, 1).is_err());
        assert!(range(0, 0, 1).is_err());
        assert!(range(u32::MAX, u32::MAX, 2).is_err());
        assert_eq!(range(u32::MAX, u32::MAX, 1).unwrap().end(), u32::MAX);
    }
}
