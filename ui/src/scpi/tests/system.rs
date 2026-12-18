// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

// Keep the four fields and the released version format stable for SCPI clients (ADR 0099: the build follows the
// version in the fourth field when the image has one; a computer and a test have none).
#[test]
fn idn_reports_the_current_four_fields() {
    let (mut s, mut ui, cv) = session();
    let reply = line(&mut s, &mut ui, &cv, "*IDN?");
    let fields: Vec<_> = reply.trim_end().split(',').collect();
    let platform = oos_hal::model::platform();
    let version = env!("CARGO_PKG_VERSION");
    let software = match oos_system::system::running_build() {
        Some(b) => format!("oos-ui {version} build {b}"),
        None => format!("oos-ui {version}"),
    };
    assert_eq!(
        fields,
        ["OOS", platform.caps.name.as_str(), platform.serial.as_deref().unwrap_or("0"), software.as_str()]
    );
}

// Break it catches: the build left out of the fourth field, put in another field, or a second field separator in
// it; the old form lost without a build. The build is the first word of the file, as `build_of` reads it.
#[test]
fn idn_software_names_the_build_after_the_version() {
    assert_eq!(super::super::dispatch::idn_software("0.2.5", None), "oos-ui 0.2.5");
    assert_eq!(
        super::super::dispatch::idn_software("0.2.5", Some("20261201-100152")),
        "oos-ui 0.2.5 build 20261201-100152"
    );
    // two builds of one release are told apart; the version is the second word, the build the fourth
    let a = super::super::dispatch::idn_software("0.2.5", Some("20261201-100152"));
    let b = super::super::dispatch::idn_software("0.2.5", Some("20261202-090000"));
    assert_ne!(a, b);
    assert_eq!(a.split(' ').nth(1), Some("0.2.5"));
    assert_eq!(a.split(' ').nth(3), Some("20261201-100152"));
}

// Break it catches: a build from the file that carries a field separator, a space or a line into a remote answer,
// so the answer would no longer have four comma-separated fields.
#[test]
fn idn_with_a_build_file_keeps_four_fields() {
    use oos_system::system::build_of;
    for (file, build) in [
        ("20261201-100152 abc123 dirty\n", "20261201-100152"),
        ("2026,12;01\n", "20261201"),
        ("a b,c\n", "a"),
        ("v1.2_3-rc\r\n", "v1.2_3-rc"),
    ] {
        let b = build_of(file);
        assert_eq!(b.as_deref(), Some(build), "{file:?}");
        let idn = format!("OOS,DHO924S,0,{}", super::super::dispatch::idn_software("0.2.5", b.as_deref()));
        assert_eq!(idn.split(',').count(), 4, "{idn}");
        assert!(idn.chars().all(|c| c.is_ascii_alphanumeric() || " ,-._".contains(c)), "{idn}");
    }
    assert_eq!(build_of(" \n"), None);
    assert_eq!(build_of(",;\n"), None);
}

// Break it catches (#1192, #1197): `:CALibrate:STARt` with a channel that is not a number (a typo such as `CH2`, an
// empty or negative one) running All without an error, or a second parameter other than ZERO or a third one starting
// a run; the error lost while the start is refused; a number above the model's channels refused instead of running its
// last channel; ZERO in lower case refused. On a board that does not run the self-calibration (`Board::selfcal`, the
// MHO900): any start, valid or not, answered other than -241 or taken, or its status answered.
#[test]
fn a_self_cal_start_without_a_channel_number_is_refused() {
    let shared: crate::board::HwShared = Default::default();
    let mut ui = Ui::new(Source::Hw { shared: shared.clone(), seen: 0 });
    let mut s = Scpi::open(0);
    let cv = Canvas::new(crate::ui::W, crate::ui::H);
    let bads = ["CH2", "-1", "2.0", "CH2,ZERO", "", "2,BOGUS", "2,ZERO,ZERO", "2,"];
    if !crate::board::Board::selfcal(crate::board::board()) {
        for arg in bads.iter().chain(&["9,zero"]) {
            line(&mut s, &mut ui, &cv, format!(":CALibrate:STARt {arg}").trim_end());
            let e = line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?");
            assert!(e.starts_with("-241,\"Hardware missing\" no self-calibration"), "{arg:?}: {e}");
            assert!(shared.lock().unwrap().cal_req.is_none(), "{arg:?} started a run");
            // a query without an answer: the error, from the reply or the queue
            let r = line(&mut s, &mut ui, &cv, ":CALibrate:STATus?");
            let e = if r.is_empty() { line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?") } else { r };
            assert!(e.starts_with("-241,\"Hardware missing\" no self-calibration"), "{arg:?}: {e}");
        }
        return;
    }
    for bad in bads {
        line(&mut s, &mut ui, &cv, format!(":CALibrate:STARt {bad}").trim_end());
        let want = format!("-224,\"Illegal parameter value\" {bad}");
        assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), want, "{bad:?}");
        assert!(shared.lock().unwrap().cal_req.is_none(), "{bad:?} started a run");
        assert_eq!(line(&mut s, &mut ui, &cv, ":CALibrate:STATus?"), "idle", "{bad:?}");
    }
    line(&mut s, &mut ui, &cv, ":CALibrate:STARt 9,zero");
    assert_eq!(line(&mut s, &mut ui, &cv, ":SYSTem:ERRor?"), "0,\"No error\"");
    assert_eq!(shared.lock().unwrap().cal_req, Some((vec![crate::model::n_ch() - 1], true, false)));
    line(&mut s, &mut ui, &cv, ":CALibrate:CANCel");
    assert!(shared.lock().unwrap().cal_cancel);
}
