// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Logical nonzero support on the Normal native sample grid. This does not
//! describe physical fetch addresses, endpoint padding or trigger timing.

use super::{Tap23, TAPS, TAP_ORIGIN};
use std::ops::Range;

/// Extremal input displacements in `x[k + 32 - j]`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Support {
    first: i64,
    last: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageSupport {
    /// Bounding span of all required input indices, in record coordinates.
    /// May extend outside the record. It is not a fetch request.
    pub required_input: Range<i64>,
    /// Page-local outputs whose nonzero inputs all lie in the record.
    pub record_interior: Option<Range<usize>>,
    /// Page-local outputs whose nonzero inputs all lie in the page itself.
    pub page_interior: Option<Range<usize>>,
}

impl Support {
    /// An all-zero kernel has no nonzero span.
    pub fn from_taps(taps: &[Tap23; TAPS]) -> Option<Self> {
        let nonzero = |c: &Tap23| c.signed() != 0;
        let displacement = |j| TAP_ORIGIN as i64 - j as i64;
        Some(Self {
            first: displacement(taps.iter().rposition(nonzero)?),
            last: displacement(taps.iter().position(nonzero)?),
        })
    }

    /// Whole-record output indices whose nonzero inputs all lie in the record.
    pub fn interior(self, depth: usize) -> Option<Range<usize>> {
        let start = (-self.first).max(0) as usize;
        let end = depth.checked_sub(self.last.max(0) as usize)?;
        (start < end).then_some(start..end)
    }

    /// A nonempty page in zero-based samples per lane. Reject invalid bounds
    /// or an input span not representable in signed record coordinates.
    pub fn for_page(self, depth: usize, page: Range<usize>) -> Option<PageSupport> {
        if page.start >= page.end || page.end > depth {
            return None;
        }
        let shift = |index: usize, delta: i64| i64::try_from(index as i128 + i128::from(delta)).ok();
        let start = shift(page.start, self.first)?;
        let end = shift(page.end, self.last)?;
        let record_interior = self.interior(depth).and_then(|interior| {
            let start = page.start.max(interior.start);
            let end = page.end.min(interior.end);
            (start < end).then(|| start - page.start..end - page.start)
        });
        Some(PageSupport { required_input: start..end, record_interior, page_interior: self.interior(page.len()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mho::fir::{construction, design::Design};

    #[test]
    fn computes_support_of_actual_integer_designs() {
        for (design, interior) in [
            (Design::Limit250, 31..9968),
            (Design::Full350, 16..9982),
            (Design::Full500, 16..9982),
            (Design::Special500, 31..9968),
        ] {
            assert_eq!(Support::from_taps(&design.taps().unwrap()).unwrap().interior(10_000), Some(interior));
        }
        let mean = Support::from_taps(&construction::adjacent_mean()).unwrap();
        assert_eq!(mean.interior(10_000), Some(0..9999));
        assert_eq!(mean.interior(1), None);
        assert_eq!(mean.interior(2), Some(0..1));
    }

    #[test]
    fn separates_page_context_from_record_context() {
        let support = Support::from_taps(&Design::Limit250.taps().unwrap()).unwrap();
        for (page, input, record, local) in [
            (0..64, -31..96, Some(31..64), Some(31..32)),
            (30..32, -1..64, Some(1..2), None),
            (40..41, 9..73, Some(0..1), None),
            (1024..2048, 993..2080, Some(0..1024), Some(31..992)),
            (9980..10_000, 9949..10_032, None, None),
        ] {
            assert_eq!(
                support.for_page(10_000, page),
                Some(PageSupport { required_input: input, record_interior: record, page_interior: local })
            );
        }
        assert_eq!(support.interior(63), None);
        assert_eq!(support.interior(64), Some(31..32));
    }

    #[test]
    fn checks_one_sided_context_and_coordinate_limits() {
        let mut taps = [Tap23(0); TAPS];
        assert_eq!(Support::from_taps(&taps), None);
        taps[40] = Tap23(-1);
        let delayed = Support::from_taps(&taps).unwrap();
        assert_eq!(delayed.for_page(10, 0..1).unwrap().required_input, -8..-7);
        assert_eq!(delayed.for_page(10, 8..10).unwrap().record_interior, Some(0..2));
        assert_eq!(delayed.interior(0), None);
        assert_eq!(delayed.for_page(10, 2..2), None);
        assert_eq!(delayed.for_page(10, Range { start: 4, end: 3 }), None);
        assert_eq!(delayed.for_page(10, 9..11), None);

        taps[0] = Tap23(1);
        let two_sided = Support::from_taps(&taps).unwrap();
        let max = usize::try_from(i64::MAX).unwrap_or(usize::MAX);
        assert_eq!(two_sided.interior(max), Some(8..max - 32));
        if usize::BITS >= 64 {
            assert_eq!(delayed.for_page(max + 1, max..max + 1).unwrap().required_input, i64::MAX - 8..i64::MAX - 7);
            assert_eq!(two_sided.for_page(max, max - 1..max), None);
            assert_eq!(two_sided.for_page(usize::MAX, usize::MAX - 1..usize::MAX), None);
            assert_eq!(two_sided.for_page(max, max - 33..max - 32).unwrap().required_input.end, i64::MAX);
        }
    }
}
