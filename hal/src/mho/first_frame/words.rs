// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own-path fields updated by the acquisition sequence. The serialized shadows
//! keep their raw words so bits outside the updated fields are carried intact.

use super::{spu, start, BRACKET, DELAY_OPTION, PREPROCESSING_RESET, SCU_RUN};

pub(super) enum ProcessingPulse {
    AfeBracket,
    PreprocessingReset,
    AcquisitionReset,
    TransmitReset,
}

impl ProcessingPulse {
    pub(super) fn level(self, word: u32, on: bool) -> u32 {
        let bit = match self {
            Self::AfeBracket => BRACKET,
            Self::PreprocessingReset => PREPROCESSING_RESET,
            Self::AcquisitionReset => start::RESET,
            Self::TransmitReset => start::TX_RESET,
        };
        (word & !bit) | if on { bit } else { 0 }
    }
}

pub(super) struct ScuControl(pub(super) u32);
impl ScuControl {
    pub(super) fn clear_run(self) -> u32 {
        self.0 & !(start::SCU_INIT | SCU_RUN)
    }
    pub(super) fn init(self, level: bool) -> u32 {
        self.0 | if level { start::SCU_INIT } else { 0 }
    }
    pub(super) fn clear_init_and_play_last(self) -> u32 {
        self.0 & !(start::SCU_INIT | start::PLAY_LAST)
    }
    pub(super) fn run(self) -> u32 {
        self.0 | SCU_RUN
    }
}

pub(super) struct ReadoutDelay(pub(super) u32);
impl ReadoutDelay {
    pub(super) fn enable(self, lanes: u32) -> u32 {
        (self.0 & spu::DELAY_KEEP) | spu::DELAY_ENABLE | DELAY_OPTION | lanes << spu::DELAY_SELECTOR_SHIFT
    }
    pub(super) fn clear(self) -> u32 {
        self.0 & !(spu::DELAY_ENABLE | spu::DELAY_SELECTOR | spu::DELAY_CODE)
    }
    pub(super) fn select(self, lanes: u32, code: u32) -> u32 {
        (self.0 & !(spu::DELAY_SELECTOR | spu::DELAY_CODE))
            | lanes << spu::DELAY_SELECTOR_SHIFT
            | (code & spu::DELAY_CODE)
    }
}

pub(super) struct AcquisitionDelay(pub(super) u32);
impl AcquisitionDelay {
    pub(super) fn select(self, code: u32) -> u32 {
        let enable = if code != 0 { spu::ACQUISITION_DELAY_ENABLE } else { 0 };
        (self.0 & spu::ACQUISITION_DELAY_KEEP)
            | enable
            | (code & spu::ACQUISITION_DELAY_CODE) << spu::ACQUISITION_DELAY_SHIFT
    }
}
