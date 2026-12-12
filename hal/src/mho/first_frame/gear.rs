// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The 1 MΩ input's admitted gear line states.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gear {
    Released = 0,
    A = 1,
    B = 2,
    C = 4,
}

impl TryFrom<u8> for Gear {
    type Error = &'static str;

    fn try_from(code: u8) -> Result<Self, Self::Error> {
        match code {
            0 => Ok(Self::Released),
            1 => Ok(Self::A),
            2 => Ok(Self::B),
            4 => Ok(Self::C),
            _ => Err("not a stock gear code"),
        }
    }
}

impl Gear {
    pub fn code(self) -> u8 {
        self as u8
    }

    /// Deassert every line that must go low before asserting a line. `None`
    /// programs all three lines, including when first claiming a GPIO.
    pub fn steps(self, prior: Option<Self>) -> impl Iterator<Item = (usize, bool)> {
        let level = |gear: Self, k| gear.code() >> k & 1u8 != 0;
        [false, true].into_iter().flat_map(move |on| {
            (0..3).filter_map(move |k| {
                (level(self, k) == on && prior.is_none_or(|f| level(f, k) != on)).then_some((k, on))
            })
        })
    }
}
