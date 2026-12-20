// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The own start's selection of a saved setup (`oos_hal::mho::start_inputs`): the analog inputs it has on and its
//! edge source, as the screen restores them, published next to the setup whenever the setup is written or restored.
//! A well-formed request the start cannot take may use the complete hand-over selection (ADR 9002).
//! A broken selection line still refuses the start.

use crate::model::Model;
use oos_hal::mho::first_frame::{AcquisitionShape, AnalogChannel};
use oos_hal::mho::start_inputs;
use std::path::Path;

const STARTED: &str = "# MHO started ";

/// Put the checksum first even when no hand-over is needed. A short copy that ends after
/// the analog source but before the logic source must never pass as an older setup.
fn with_selection(text: &str, channels: usize, started: Option<AcquisitionShape>) -> String {
    let fallback = started.and_then(|s| start_inputs::fitted(s, channels).ok());
    let body = format!("{}{text}", fallback.map_or_else(|| "none\n".into(), start_inputs::text));
    format!("{STARTED}{} {body}", checksum(&body))
}

#[cfg(test)]
pub(crate) fn startup_text(m: &Model, channels: usize, started: Option<AcquisitionShape>) -> String {
    with_selection(&crate::store::setup_text(m), channels, started)
}

fn checksum(body: &str) -> String {
    use oos_hal::update::hash::{hex, sha256};
    hex(&sha256(body.as_bytes()))
}

/// Whether a refused setup line's key is one of the selection: an input's `on` (any key `ch….on`, also one the parser
/// refuses as no input of the board, `ch5.on` or `ch0.on`) or a source line.
fn selection_key(key: &str) -> bool {
    (key.starts_with("ch") && key.ends_with(".on")) || ["trig_src", "trig_ref", "trig_la"].contains(&key)
}

/// The selection of a setup file's bytes on a model with `channels` inputs.
pub(crate) fn of_setup(bytes: &[u8], channels: usize) -> Option<AcquisitionShape> {
    let (requested, saved) = selections(bytes, channels)?;
    requested.or_else(|| {
        let started = crate::board::mho::started_layout().or(saved)?;
        start_inputs::fitted(started, channels).ok()
    })
}

/// Keep a valid but unsupported request distinct from a broken file. Only a checked
/// hand-over in this file can survive a restart without an owner.
fn selections(bytes: &[u8], channels: usize) -> Option<(Option<AcquisitionShape>, Option<AcquisitionShape>)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let (text, started) = if let Some(saved) = text.strip_prefix(STARTED) {
        let (digest, body) = saved.split_once(' ')?;
        if digest != checksum(body) {
            return None;
        }
        let (line, setup) = body.split_once('\n')?;
        let shape = if line == "none" {
            None
        } else {
            let (list, source) = line.split_once(' ')?;
            Some(start_inputs::explicit(list, Some(start_inputs::channel(source).ok()?)).ok()?)
        };
        (setup, shape)
    } else {
        (text, None)
    };
    // A truncated setup must not select channels from Model::default(). Old setups need
    // no hand-over comment or optional reference and logic source lines.
    let mut seen = std::collections::BTreeSet::new();
    if text.lines().any(|line| line.trim_start().starts_with("# MHO started")) {
        return None;
    }
    for (_, _, pair) in oos_hal::key_value_lines(text, |l| l) {
        if let Some((key, _)) = pair {
            let key = key.trim();
            if selection_key(key) {
                if key.starts_with("ch") && !matches!(key, "ch1.on" | "ch2.on" | "ch3.on" | "ch4.on") {
                    return None;
                }
                if !seen.insert(key) {
                    return None;
                }
            }
        }
    }
    if !matches!(channels, 2 | 4)
        || !seen.contains("trig_src")
        || !(1..=channels).all(|n| seen.contains(format!("ch{n}.on").as_str()))
    {
        return None;
    }
    let (m, bad) = crate::store::parse_setup_keyed(text);
    if bad.iter().any(|(key, _)| selection_key(key)) || (m.trig_ref.is_some() && m.trig_la.is_some()) {
        return None;
    }
    Some((of_model(&m, channels), started.and_then(|s| start_inputs::fitted(s, channels).ok())))
}

impl crate::ui::Ui {
    #[cfg(target_os = "linux")]
    pub(crate) fn restore_start_selection(&mut self, text: &str) {
        self.start_up.restored = selections(text.as_bytes(), crate::model::n_ch()).and_then(|(_, saved)| saved);
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn mho_startup_text(&self) -> String {
        let started = crate::board::mho::started_layout().or(self.start_up.restored);
        with_selection(&self.restart_setup(), crate::model::n_ch(), started)
    }
}

/// rcS runs this before the screen and publisher. Only a missing directory entry on
/// mounted storage means first boot. Never expose a partial copy to either reader.
#[cfg(target_os = "linux")]
pub(crate) fn restore_card(card: &Path, ram: &Path) -> std::io::Result<()> {
    use std::{fs, io};
    let meta = match fs::symlink_metadata(card) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::metadata(card.parent().ok_or(e)?)?;
            return oos_hal::fsutil::remove_durable(ram);
        }
        other => other?,
    };
    if !meta.is_file() || meta.len() > super::MAX_TEXT as u64 {
        return Err(io::Error::other("expected a regular startup setup of at most 64 KiB"));
    }
    let bytes = fs::read(card)?;
    if bytes.len() as u64 != meta.len() || selections(&bytes, crate::model::n_ch()).is_none() {
        return Err(io::Error::other("incomplete or invalid startup setup"));
    }
    oos_hal::fsutil::write_atomic(ram, &bytes, &Default::default())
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
        assert_eq!(selection("", 4), None, "an empty file is not an absent setup");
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

    #[test]
    #[cfg(target_os = "linux")]
    fn cold_restore_distinguishes_absence_from_a_failed_or_short_copy() {
        use std::fs;
        let d = std::env::temp_dir().join(format!("oos-card-restore-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let ram = d.join("oos-ui.setup");
        let card = d.join("card");
        restore_card(&card, &ram).unwrap();
        assert_eq!(start_inputs::read_at(&ram), Ok(start_inputs::FALLBACK));
        fs::create_dir(&card).unwrap();
        assert!(restore_card(&card, &ram).is_err());
        assert!(!ram.exists());
        fs::remove_dir(&card).unwrap();
        let legacy = setup(10, "3");
        fs::write(&card, &legacy).unwrap();
        restore_card(&card, &ram).unwrap();
        let saved = startup_text(&Model { trig_la: Some(1), ..Model::default() }, 4, None);
        for end in [0, 5, saved.find("trig_la").unwrap(), saved.len() - 1] {
            fs::write(&card, &saved[..end]).unwrap();
            assert!(restore_card(&card, &ram).is_err());
            assert_eq!(fs::read_to_string(&ram).unwrap(), legacy);
        }
        fs::write(d.join("oos-ui.setup.failed"), "").unwrap();
        let mut startup = crate::ui::startup_store::Startup::spawn(ram.clone(), Some(card.clone()));
        startup.flush(startup_text(&Model::default(), 4, None));
        assert_eq!(fs::read_to_string(&card).unwrap(), saved[..saved.len() - 1]);
        assert!(start_inputs::read_at(&ram).is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_partial_startup_file_cannot_turn_a_logic_source_into_an_analog_one() {
        let m = Model { trig_la: Some(1), ..Model::default() };
        let saved = startup_text(&m, 4, None);
        let (prefix, _) = saved.split_once("trig_la = 1").unwrap();
        assert_eq!(selection(prefix, 4), None);
        assert_eq!(selection(&saved, 4), None);
        let direct = startup_text(&Model::default(), 4, None);
        assert_eq!(selection(&direct, 4).as_deref(), Some("1 1\n"));
        assert_eq!(selection(direct.trim_end(), 4), None);
        assert_eq!(selection(&setup(9, "3"), 4).as_deref(), Some("1,4 4\n"));
    }

    #[test]
    fn a_refusal_keeps_the_whole_start_across_a_cold_boot() {
        for mask in 1..=15 {
            for source in 0..4 {
                let Ok(start) = AcquisitionShape::from_mask(mask, AnalogChannel::from_index(source).unwrap()) else {
                    continue;
                };
                for (request, source) in [(0, 0), (1, 1), (6, 3), (9, 3), (15, 2)] {
                    let m = crate::store::parse_setup(&setup(request, &source.to_string())).unwrap();
                    let saved = startup_text(&m, 4, Some(start));
                    assert_eq!(crate::store::parse_setup(&saved).unwrap(), m);
                    let expected = match request {
                        9 | 15 => {
                            AcquisitionShape::from_mask(request, AnalogChannel::from_index(source).unwrap()).unwrap()
                        }
                        _ => start,
                    };
                    assert_eq!(of_setup(saved.as_bytes(), 4), Some(expected));
                }
            }
        }
    }

    #[test]
    fn the_start_must_fit_and_cannot_repair_corrupt_input() {
        let start = start_inputs::explicit("1,2", Some(AnalogChannel::Ch2)).unwrap();
        let other = start_inputs::explicit("1,4", None).unwrap();
        let refused = setup(8, "3");
        let m = crate::store::parse_setup(&refused).unwrap();
        for no_fit in [None, Some(other)] {
            assert_eq!(of_setup(startup_text(&m, 2, no_fit).as_bytes(), 2), None);
        }
        let saved = startup_text(&m, 2, Some(start));
        assert_eq!(of_setup(saved.as_bytes(), 2), Some(start));
        assert_eq!(of_setup(saved.as_bytes(), 4), Some(AcquisitionShape::Single(AnalogChannel::Ch4)));
        assert_eq!(of_setup(saved.replace("1,2 2", "1,2 1").as_bytes(), 2), None);
        assert_eq!(of_setup(saved.trim_end().as_bytes(), 2), None);
        crate::board::mho::test_own_hold(3, 1);
        for row in ["trig_ref = 0", "trig_la = 1"] {
            assert_eq!(of_setup(format!("{}{row}\n", setup(1, "0")).as_bytes(), 4), Some(start));
        }
        assert_eq!(of_setup(refused.as_bytes(), 2), Some(start));
        for bad in ["", "garbage", "trig_src = 0", "ch1.on = true"] {
            assert_eq!(of_setup(bad.as_bytes(), 4), None);
        }
        for bad in [
            "trig_src = 0",
            "trig_src = 9",
            "ch1.on = x",
            "trig_ref = 0\ntrig_la = 2",
            "ch5.on = true",
            "ch01.on = true",
            "trig_src 1",
            "trig_la = 16",
        ] {
            let input = format!("{}{bad}\n", setup(1, "1"));
            assert_eq!(of_setup(input.as_bytes(), 4), None, "{bad}");
        }
        crate::board::mho::test_own_hold(1, 3);
        assert_eq!(of_setup(setup(1, "1").as_bytes(), 4), None);
    }

    #[test]
    fn setup_writes_cannot_publish_two_trigger_sources() {
        use crate::ui::mho_band_tests::screen;
        for (first, second) in [("trig_la", "trig_ref"), ("trig_ref", "trig_la")] {
            let (mut ui, _, mut scpi, cv) = screen(0);
            let line = format!(":SYST:SET {first}=0;:SYST:SET {second}=1;:SYST:ERR?");
            assert!(scpi.exec_line(&mut ui, &cv, &line).starts_with(b"-224,"));
            let query = format!(":SYST:GET? {first};:SYST:GET? {second}");
            assert_eq!(scpi.exec_line(&mut ui, &cv, &query), b"0;none");
            let saved = crate::startup_text(&ui);
            assert_eq!(selection(&saved, 4).as_deref(), Some("1 1\n"));
            let (m, bad) = ui.live_setup(&format!("{first}=0\n{second}=1"));
            assert_eq!(bad.len(), 1);
            ui.m = m;
            assert_eq!(scpi.exec_line(&mut ui, &cv, &query), b"0;none");
            let line = format!(":SYST:SET {first}=none;:SYST:SET {second}=1;{query}");
            assert_eq!(scpi.exec_line(&mut ui, &cv, &line), b"none;1");
        }
    }

    #[test]
    fn setup_publication_distinguishes_the_live_layout_from_the_next_start() {
        use crate::ui::{mho_band_tests::screen, startup_store::Startup};
        let d = std::env::temp_dir().join(format!("oos-next-layout-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("oos-ui.setup");
        let (mut ui, _, mut scpi, cv) = screen(0);
        for (on, expected) in [("ON", "2 2\n"), ("OFF", "1 1\n")] {
            let set = format!(":CHAN1:DISP OFF;:CHAN2:DISP {on};:TRIG:EDGE:SOUR CHAN2;:TRIG:SOUR?");
            assert_eq!(scpi.exec_line(&mut ui, &cv, &set), b"CHAN1");
            ui.step(0.02);
            assert!(ui.m.ch[0].on && !ui.m.ch[1].on);
            let saved = crate::startup_text(&ui);
            Startup::spawn(path.clone(), None).flush(saved.clone());
            assert_eq!(start_inputs::read_at(&path).map(text).as_deref(), Ok(expected));
            let (m, bad) = ui.live_setup(&std::fs::read_to_string(&path).unwrap());
            assert!(bad.is_empty());
            assert_eq!((m.ch[0].on, m.ch[1].on, m.trig_src), (false, on == "ON", 1));
            std::fs::write(&path, saved.trim_end()).unwrap();
            assert!(start_inputs::read_at(&path).is_err());
            publish(&path, || Ok(())).unwrap();
            assert!(start_inputs::read_at(&path).is_err());
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_card_alone_recovers_the_selection_and_a_stale_record_cannot() {
        let d = std::env::temp_dir().join(format!("oos-mho-reboot-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("oos-ui.setup");
        let card = d.join("card.setup");
        let start = start_inputs::explicit("2,4", Some(AnalogChannel::Ch4)).unwrap();
        let m = crate::store::parse_setup(&setup(1, "1")).unwrap();
        let mut startup = crate::ui::startup_store::Startup::spawn(path.clone(), Some(card.clone()));
        startup.flush(startup_text(&m, 4, Some(start)));
        assert_eq!(start_inputs::read_at(&path), Ok(start));
        std::fs::remove_file(start_inputs::record_path(&path)).unwrap();
        std::fs::copy(&card, &path).unwrap();
        assert!(start_inputs::read_at(&path).is_err());
        publish(&path, || Ok(())).unwrap();
        assert_eq!(start_inputs::read_at(&path), Ok(start));
        std::fs::write(&path, setup(1, "1")).unwrap();
        assert!(start_inputs::read_at(&path).is_err());
        publish(&path, || Ok(())).unwrap();
        assert!(start_inputs::read_at(&path).is_err());
        std::fs::remove_dir_all(d).unwrap();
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
