// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own start's selection of a saved setup (`oos_hal::mho::start_inputs`): the analog inputs it has on and its
//! edge source, as the screen restores them, published next to the setup whenever the setup is written or restored.
//! Only a selection the setup states validly is taken: a line of an input's `on`, of the source or of a non-analog
//! source that the file could not give, a non-analog source, a source that is off, or an input the model does not
//! have give none (the start refuses then), never another selection than the one saved.

use crate::model::Model;
use oos_hal::mho::first_frame::{AcquisitionShape, AnalogChannel};
use oos_hal::mho::start_inputs;
use std::path::Path;

/// Whether a refused setup line's key is one of the selection: an input's `on` (any key `ch….on`, also one the parser
/// refuses as no input of the board, `ch5.on` or `ch0.on`) or a source line.
fn selection_key(key: &str) -> bool {
    (key.starts_with("ch") && key.ends_with(".on")) || ["trig_src", "trig_ref", "trig_la"].contains(&key)
}

/// The selection of a setup file's bytes on a model with `channels` inputs.
pub(crate) fn of_setup(bytes: &[u8], channels: usize) -> Option<AcquisitionShape> {
    let (m, bad) = crate::store::parse_setup_keyed(std::str::from_utf8(bytes).ok()?);
    if bad.iter().any(|(key, _)| selection_key(key)) {
        return None;
    }
    of_model(&m, channels)
}

fn of_model(m: &Model, channels: usize) -> Option<AcquisitionShape> {
    if m.trig_ref.is_some() || m.trig_la.is_some() {
        return None;
    }
    let mask = m.ch.iter().enumerate().fold(0, |mask, (i, ch)| mask | (u32::from(ch.on) << i));
    let shape = AcquisitionShape::from_mask(mask, AnalogChannel::from_index(m.trig_src).ok()?).ok()?;
    start_inputs::fitted(shape, channels).ok()
}

/// Runs `write` (of the setup at `setup`, or nothing) and publishes the selection of the setup it leaves on disk, for
/// this unit's model (`start_inputs::publish`).
pub(crate) fn publish(setup: &Path, write: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
    start_inputs::publish(setup, write, |bytes| of_setup(bytes, crate::model::n_ch()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_inputs::text;

    fn setup(mask: u32, source: &str) -> String {
        let mut s = format!("trig_src = {source}\n");
        for c in 0..4 {
            s.push_str(&format!("ch{}.on = {}\n", c + 1, mask & (1 << c) != 0));
        }
        s
    }

    fn selection(text: &str, channels: usize) -> Option<String> {
        of_setup(text.as_bytes(), channels).map(start_inputs::text)
    }

    #[test]
    fn every_mask_and_source_is_taken_as_saved_and_only_where_the_model_has_it() {
        for mask in 1u32..=15 {
            for source in 0..4 {
                let s = setup(mask, &source.to_string());
                let on = mask & (1 << source) != 0;
                let shape = AcquisitionShape::from_mask(mask, AnalogChannel::from_index(source).unwrap()).ok();
                assert_eq!(shape.is_some(), on);
                assert_eq!(of_setup(s.as_bytes(), 4), shape, "{mask:#x} {source}");
                // a 2-channel model: only CH1 and CH2, never the saved mask with CH3 or CH4 switched off
                assert_eq!(of_setup(s.as_bytes(), 2), shape.filter(|_| mask < 4), "{mask:#x} {source}");
            }
        }
        assert_eq!(selection(&setup(0b1101, "3"), 4).as_deref(), Some("1,3,4 4\n"));
        assert_eq!(selection("", 4).as_deref(), Some(text(start_inputs::FALLBACK).as_str()), "the default setup");
    }

    // Break it catches: a source line the parser left out taken as the default CH1, a non-analog source or a source
    // that is off taken as an analog one, a selection field of another kind of failure let through.
    #[test]
    fn a_selection_the_setup_does_not_state_validly_is_none() {
        let on = setup(0b0001, "0");
        for (key, value) in [
            ("trig_src", "bad"),
            ("trig_src", "9"),
            ("trig_src", "-1"),
            ("ch1.on", "maybe"),
            ("ch2.on", "2"),
            ("ch4.on", ""),
            ("trig_ref", "99"),
            ("trig_la", "x"),
            ("trig_ref", "0"),
            ("trig_la", "3"),
        ] {
            assert_eq!(selection(&format!("{on}{key} = {value}\n"), 4), None, "{key} = {value}");
        }
        for (key, value) in [("ch5.on", "true"), ("ch01.on", "bad"), ("ch0.on", "false"), ("ch 2.on", "true")] {
            assert_eq!(selection(&format!("{on}{key} = {value}\n"), 4), None, "{key} = {value}");
        }
        assert_eq!(selection(&format!("{on}trig_src 2\n"), 4), None, "a source line without '='");
        assert_eq!(selection(&format!("{on}ch5.on true\n"), 4), None, "an input's line without '='");
        assert_eq!(selection(&setup(0b0001, "1"), 4), None, "the source off");
        assert_eq!(selection(&setup(0, "0"), 4), None, "no input on");
        assert_eq!(of_setup(b"\xff\xfe", 4), None, "not text");
        // what is not the selection keeps the setup's ordinary leniency
        let other = format!("{on}tscale = bad\nunknown_key = 1\nno equals sign\n");
        assert_eq!(selection(&other, 4).as_deref(), Some("1 1\n"));
        assert_eq!(selection(&format!("{on}trig_type = nonsense\n"), 4).as_deref(), Some("1 1\n"));
        // a key the parser does not know at all is ignored by the screen too, which restores CH1 alone
        assert_eq!(selection(&format!("{on}CH2.on = true\n"), 4).as_deref(), Some("1 1\n"));
    }

    // Break it catches: a promoted setup leaving the selection of the one before it (the CH1 of the restored setup
    // after a CH2 setup was promoted), the record written for a model of other inputs.
    #[test]
    fn a_promoted_setup_publishes_its_own_selection() {
        let d = std::env::temp_dir().join(format!("oos-mho-selection-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("oos-ui.setup");
        std::fs::write(&path, setup(0b0001, "0")).unwrap();
        publish(&path, || Ok(())).unwrap();
        assert_eq!(start_inputs::read_at(&path).map(text).as_deref(), Ok("1 1\n"));
        let mut startup = crate::ui::startup_store::Startup::spawn(path.clone(), None);
        let next = setup(0b0010, "1");
        startup.observe(next.clone(), std::time::Duration::ZERO, true);
        startup.observe(next.clone(), std::time::Duration::from_secs(10), true);
        startup.flush(next.clone());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), next);
        assert_eq!(start_inputs::read_at(&path).map(text).as_deref(), Ok("2 2\n"));
        // a promotion whose card write fails leaves the setup in RAM and its record as they were
        let card = d.join("no-card").join("oos-ui.setup");
        let mut failing = crate::ui::startup_store::Startup::spawn(path.clone(), Some(card));
        let third = setup(0b1000, "3");
        failing.flush(third);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), next);
        assert_eq!(start_inputs::read_at(&path).map(text).as_deref(), Ok("2 2\n"));
        // a promotion whose selection is not published (the RAM setup renamed already), then the screen back at the
        // stored setup and the flush at exit, the failure gone by then: the stored setup and its record are written
        // again, so a restart does not restore the failed candidate
        let mut startup = crate::ui::startup_store::Startup::spawn(path.clone(), None);
        let blocked = start_inputs::record_path(&path);
        std::fs::remove_file(&blocked).unwrap();
        std::fs::create_dir_all(blocked.join("not a record")).unwrap();
        let fourth = setup(0b0100, "2");
        startup.observe(fourth.clone(), std::time::Duration::ZERO, true);
        startup.observe(fourth.clone(), std::time::Duration::from_secs(10), true);
        while startup.pending() {
            startup.observe(fourth.clone(), std::time::Duration::from_secs(11), true);
            std::thread::yield_now();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), fourth, "renamed before the publication failed");
        std::fs::remove_dir_all(&blocked).unwrap();
        startup.flush(next.clone());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), next);
        assert_eq!(start_inputs::read_at(&path).map(text).as_deref(), Ok("2 2\n"));
        // a restart publishes again from the setup on disk, whatever record an earlier process left
        std::fs::write(start_inputs::record_path(&path), "1 1 sha256:00\n").unwrap();
        assert!(start_inputs::read_at(&path).is_err());
        publish(&path, || Ok(())).unwrap();
        assert_eq!(start_inputs::read_at(&path).map(text).as_deref(), Ok("2 2\n"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
