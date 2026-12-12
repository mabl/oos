// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own start's fixed input and comparator selection.

use super::first_frame::{AcquisitionShape, AnalogChannel};

/// Selection published in RAM after the panel restores a saved setup.
pub const PATH: &str = "/tmp/oos-mho-selection";
pub const SAVED_SETUP: &str = "/tmp/oos-ui.setup";
pub const FALLBACK: AcquisitionShape = AcquisitionShape::Single(AnalogChannel::Ch1);

pub fn channel(digit: &str) -> Result<AnalogChannel, String> {
    match digit.as_bytes() {
        [ch @ b'1'..=b'4'] => AnalogChannel::from_index((ch - b'1') as usize),
        _ => Err("expected one channel from 1 to 4".into()),
    }
}

pub fn explicit(list: &str, trigger: Option<AnalogChannel>) -> Result<AcquisitionShape, String> {
    let mut mask = 0u32;
    for item in list.split(',') {
        let bit = channel(item)?.mask();
        if bit <= mask {
            return Err("--channel requires unique channels in ascending order".into());
        }
        mask |= bit;
    }
    let source = trigger.unwrap_or(AnalogChannel::from_index(mask.trailing_zeros() as usize)?);
    AcquisitionShape::from_mask(mask, source).map_err(Into::into)
}

pub fn restored(text: &str) -> Result<AcquisitionShape, String> {
    let (list, source) = text.trim_end_matches('\n').split_once(' ').ok_or("no saved analog input list and source")?;
    explicit(list, Some(channel(source)?))
}

pub fn text(shape: AcquisitionShape) -> String {
    let channels = shape.active().map(|(_, c)| (c.index() + 1).to_string()).collect::<Vec<_>>().join(",");
    format!("{channels} {}\n", shape.trigger().index() + 1)
}

pub fn read() -> Result<AcquisitionShape, String> {
    match std::fs::read_to_string(PATH) {
        Ok(s) => restored(&s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::path::Path::new(SAVED_SETUP).exists() {
                Err("the saved setup's selection is not ready; use --channel LIST or start after the screen restores it".into())
            } else {
                Ok(FALLBACK)
            }
        }
        Err(e) => Err(format!("the saved input selection could not be read: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_selection_preserves_every_active_comparator() {
        for mask in 1..16 {
            for source in 0..4 {
                let ch = AnalogChannel::from_index(source).unwrap();
                if mask & ch.mask() == 0 || !matches!(mask, 1 | 2 | 4 | 8 | 9) {
                    assert!(AcquisitionShape::from_mask(mask, ch).is_err());
                } else {
                    let shape = AcquisitionShape::from_mask(mask, ch).unwrap();
                    assert_eq!(restored(&text(shape)), Ok(shape));
                }
            }
        }
        for bad in ["", "none", "2,3 4", "1,4,4 1", "1 1\n4 4"] {
            assert!(restored(bad).is_err());
        }
        assert_eq!(FALLBACK.mask(), 1);
    }
}
