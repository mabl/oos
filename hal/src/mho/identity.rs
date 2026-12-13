// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The MHO900's analog identity: the model whose profile a start uses, the inputs it has and the full-bandwidth
//! selector its calibration is read with (docs/mho.md, "Model identity"). It is resolved once from the platform
//! (`model::Platform`: vendor.bin, the image's unit file, `/oos/limits.conf`, `--model`) by `resolve`, which the own
//! start, its `--check` and the screen's own path all call, so that none of them takes the model from another source.
//!
//! For an acquisition (`Purpose::Acquire`) only the unit's own vendor.bin is proof of the model: a forced name
//! (`--model`, `model =`) may repeat it but never replaces it, a name outside the table is refused, and the family's
//! name alone is no model. A name the stock firmware only labels (`Standing::Label`) is identified, never started.
//! The inputs are the fewest of the vendor's profile, the forced model and every `channels =` line of both files
//! (`settle`): a restriction narrows, no file widens. The image's `model_limits` must be well formed;
//! `hardware` resolves to the same limits as `model`, as no setting beyond the model's is qualified.

use super::calfiles;
use super::first_frame::AcquisitionShape;
use crate::model::{LimitsPolicy, Platform, Source};

/// How a profile is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// a model of Rigol's data sheet, which the own start takes
    Known,
    /// a name the stock firmware labels with its inputs and bandwidth, not shown to ship: identified only, no live
    /// start, and no generator, LA port, probe pods or EXT input inferred
    Label,
}

/// A model of the MHO900 family: its name, rated bandwidth, analog inputs and how it is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: &'static str,
    pub rated_mhz: u32,
    pub channels: usize,
    pub standing: Standing,
}

impl Profile {
    /// The stock full-bandwidth selector of the model (`calfiles::model_selector`): 12, 14, 17 or 18.
    pub fn selector(&self) -> u32 {
        calfiles::model_selector(self.rated_mhz).expect("every profile's bandwidth has a selector")
    }
}

const fn known(name: &'static str, rated_mhz: u32, channels: usize) -> Profile {
    Profile { name, rated_mhz, channels, standing: Standing::Known }
}

const fn label(name: &'static str, rated_mhz: u32, channels: usize) -> Profile {
    Profile { name, rated_mhz, channels, standing: Standing::Label }
}

/// The profiles. Known: from the data sheet (the MHO98 the 1 GHz edition, its name from the `*IDN?` of one unit).
/// Labels: names the stock firmware gives with their inputs and bandwidth.
pub const PROFILES: [Profile; 7] = [
    known("MHO934", 350, 4),
    known("MHO954", 500, 4),
    known("MHO984", 800, 4),
    known("MHO98", 1000, 4),
    label("MHO982", 800, 2),
    label("MHO994", 1000, 4),
    label("MHO984D", 1000, 4),
];

/// The profile of a model name (case-insensitive, trimmed); None for the family's name or any other.
pub fn profile(name: &str) -> Option<&'static Profile> {
    let n = name.trim().to_ascii_uppercase();
    PROFILES.iter().find(|p| p.name == n)
}

/// The names the own start takes, for messages.
pub fn known_names() -> String {
    PROFILES.iter().filter(|p| p.standing == Standing::Known).map(|p| p.name).collect::<Vec<_>>().join(", ")
}

/// What the identity is resolved for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// anything that acquires on the board (the own start and its check, the first-frame diagnostic, the screen's
    /// own path): the unit's own identity only
    Acquire,
    /// an offline plan without the board: the platform's model, a forced one too, but no family name
    Plan,
}

/// Where a resolved profile's name came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proof {
    Vendor,
    Forced,
    Assumed,
}

/// The resolved analog identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Analog {
    pub profile: &'static Profile,
    /// the inputs a selection may use: never more than the profile's
    pub channels: usize,
    /// the built-in generators the unit's capabilities allow (`model::Caps::generators`, settled)
    pub generators: usize,
    pub policy: LimitsPolicy,
    pub proof: Proof,
}

impl Analog {
    pub fn name(&self) -> &'static str {
        self.profile.name
    }

    /// The model's full-bandwidth selector, the one form a hand-over carries.
    pub fn selector(&self) -> u32 {
        self.profile.selector()
    }

    /// `shape` when it acquires only inputs this unit has.
    pub fn fit(&self, shape: AcquisitionShape) -> Result<AcquisitionShape, String> {
        super::start_inputs::fitted(shape, self.channels)
    }

    /// The hand-over's model, selector and inputs are this identity's; else why not.
    pub fn check_handover(&self, model: &str, selector: u32, shape: AcquisitionShape) -> Result<(), String> {
        if model != self.name() {
            return Err(format!("the hand-over is of an {}, this unit is an {}", model, self.name()));
        }
        if selector != self.selector() {
            return Err(format!(
                "the hand-over's model selector {} is not the {}'s {}",
                selector,
                self.name(),
                self.selector()
            ));
        }
        self.fit(shape).map(|_| ())
    }

    /// A recording of the stock system (a snapshot of `model` set up on input `channel`, 1 to 4) may drive this unit:
    /// the same model and an input the unit has. A recording of another model or input is never replayed.
    pub fn check_recording(&self, model: &str, channel: usize) -> Result<(), String> {
        if !model.trim().eq_ignore_ascii_case(self.name()) {
            return Err(format!("the recording is of an {:?}, this unit is an {}", model, self.name()));
        }
        if channel == 0 || channel > self.channels {
            return Err(format!(
                "the recording's CH{} is not an input of this unit ({} inputs)",
                channel, self.channels
            ));
        }
        Ok(())
    }

    /// One line for a report: the model, its proof, inputs, selector and limits policy.
    pub fn line(&self) -> String {
        let proof = match self.proof {
            Proof::Vendor => "from vendor.bin",
            Proof::Forced => "forced, for planning only",
            Proof::Assumed => "assumed, for planning only",
        };
        format!(
            "{} ({}), {} inputs, full-bandwidth selector {}; {}",
            self.name(),
            proof,
            self.channels,
            self.selector(),
            policy_text(self.policy)
        )
    }
}

/// The limits policy as reported: `hardware` says that it is no wider.
pub fn policy_text(policy: LimitsPolicy) -> &'static str {
    match policy {
        LimitsPolicy::Model => "model limits: model",
        LimitsPolicy::Hardware => {
            "model limits: hardware, no wider than the model's (no setting beyond them is qualified)"
        }
    }
}

/// The analog identity of `p` for `purpose`, or why there is none.
pub fn resolve(p: &Platform, purpose: Purpose) -> Result<Analog, String> {
    if let Some(m) = &p.foreign {
        return Err(format!("vendor.bin names {:?}, another board", m));
    }
    if let Some(r) = p.requested.iter().find(|r| profile(r).is_none()) {
        return Err(format!("the model override {:?} is not a model of the table", r));
    }
    if purpose == Purpose::Acquire {
        if let Some(s) = p.substituted.first() {
            return Err(format!("{}: an acquisition takes the unit's own sources only", s));
        }
    }
    if let Some(f) = p.faults.first() {
        return Err(f.clone());
    }
    let policy = p.model_limits.clone()?;
    if purpose == Purpose::Plan {
        let profile = profile(&p.caps.name)
            .ok_or_else(|| format!("{} is not a model: one of {} names the profile", p.caps.name, known_names()))?;
        if p.requested.iter().any(|r| self::profile(r) != Some(profile)) {
            return Err("the model overrides disagree".into());
        }
        let proof = match p.source {
            Source::Vendor => Proof::Vendor,
            Source::Forced => Proof::Forced,
            Source::Assumed => Proof::Assumed,
        };
        let channels = p.caps.channels.min(profile.channels);
        return Ok(Analog { profile, channels, generators: p.caps.generators, policy, proof });
    }
    let Some(named) = p.vendor_model.as_deref() else {
        return Err("the model is not read from the unit's vendor.bin; --model and model = are no proof of it".into());
    };
    let profile = profile(named).ok_or_else(|| format!("vendor.bin names {:?}, not a model of the table", named))?;
    if profile.standing == Standing::Label {
        return Err(format!("{} is a label of the stock firmware only: identified, not started", profile.name));
    }
    if let Some(q) = p.requested.iter().filter_map(|r| self::profile(r)).find(|q| q.name != profile.name) {
        return Err(format!(
            "the model override {} is not the unit's {} (vendor.bin): an override never replaces it",
            q.name, profile.name
        ));
    }
    let channels = p.caps.channels.min(profile.channels);
    Ok(Analog { profile, channels, generators: p.caps.generators, policy, proof: Proof::Vendor })
}

/// The identity an offline plan takes (`mho-start --own --plan`): the model named or vendor.bin's, a label too, but
/// never one only assumed. It authorizes nothing on the board.
pub fn planned(p: &Platform) -> Result<Analog, String> {
    let a = resolve(p, Purpose::Plan)?;
    if a.proof == Proof::Assumed {
        return Err("the model is only assumed (no readable vendor.bin): name it with --model".into());
    }
    Ok(a)
}

/// The one check of live authority: the process-wide platform's identity for an acquisition, or why there is none.
/// Every path that acquires on the board takes it before it touches the board.
pub fn live() -> Result<Analog, String> {
    unit(Purpose::Acquire)
}

/// The process-wide platform's identity (`model::platform`).
pub fn unit(purpose: Purpose) -> Result<Analog, String> {
    resolve(crate::model::platform(), purpose)
}

/// The platform's inputs narrowed to the fewest of the vendor's profile, the model in effect and every `channels =`
/// of the unit file and the limits file, whatever their order and whether a model was forced. On a unit whose
/// vendor.bin names no known model (a label, the family's name, another name), and under a label in effect, the LA
/// port, the generators and the EXT input are off whatever a file or a forced model says: nothing is inferred for it.
pub fn settle(p: &mut Platform) {
    let vendor = p.vendor_model.as_deref().and_then(profile).map(|v| v.channels);
    let lines = p.unit.iter().chain(&p.overrides).filter_map(|l| l.strip_prefix("channels = "));
    let fewest = lines.filter_map(|v| v.parse::<usize>().ok()).chain(vendor).min();
    if let Some(n) = fewest {
        p.caps.channels = p.caps.channels.min(n);
    }
    let known = |name: &str| profile(name).is_some_and(|q| q.standing == Standing::Known);
    let label = profile(&p.caps.name).is_some_and(|q| q.standing == Standing::Label);
    if label || p.vendor_model.as_deref().is_some_and(|v| !known(v)) {
        p.caps.la = false;
        p.caps.generators = 0;
        p.caps.ext_trig = false;
    }
}

#[cfg(test)]
#[cfg(oos_board = "mho")]
mod tests {
    use super::super::first_frame::{AcquisitionShape, AnalogChannel};
    use super::*;
    use crate::model::encode_vendor;

    fn vendor(model: &str) -> Vec<u8> {
        encode_vendor(&[(5, model), (7, "MHO9A000000000")])
    }

    fn build(model: Option<&str>, unit: Option<&str>, conf: Option<&str>, force: Option<&str>) -> Platform {
        let v = model.map(vendor);
        Platform::build_unit(v.as_deref(), unit, conf, force)
    }

    fn acquire(p: &Platform) -> Result<Analog, String> {
        resolve(p, Purpose::Acquire)
    }

    // Break it catches: a known model's own identity refused, or its selector taken from another bandwidth.
    #[test]
    fn the_units_own_identity_is_proof() {
        for (m, sel) in [("MHO934", 12), ("MHO954", 14), ("MHO984", 17), ("MHO98", 18)] {
            let a = acquire(&build(Some(m), None, None, None)).unwrap();
            assert_eq!(
                (a.name(), a.channels, a.selector(), a.proof, a.policy),
                (m, 4, sel, Proof::Vendor, LimitsPolicy::Model)
            );
        }
        let a = acquire(&build(Some("mho984"), None, None, Some("MHO984"))).unwrap();
        assert_eq!(a.name(), "MHO984", "an override that repeats the unit's model");
        assert_eq!(a.line(), "MHO984 (from vendor.bin), 4 inputs, full-bandwidth selector 17; model limits: model");
    }

    // Break it catches: a forced, unknown, family or foreign name taken as the model of a start, an override that
    // replaces vendor.bin's model, in either place and order.
    #[test]
    fn no_forced_name_is_proof_for_a_start() {
        let refused = |p: Platform, why: &str| {
            let e = acquire(&p).unwrap_err();
            assert!(e.contains(why), "{e}");
        };
        refused(build(None, None, None, Some("MHO984")), "not read from the unit's vendor.bin");
        refused(build(None, None, Some("model = MHO984\n"), None), "not read from the unit's vendor.bin");
        refused(build(Some("MHO984"), None, None, Some("MHO954")), "override MHO954 is not the unit's MHO984");
        refused(build(Some("MHO984"), None, Some("model = MHO954\n"), None), "override MHO954");
        refused(build(Some("MHO984"), None, Some("model = MHO954\n"), Some("MHO984")), "override MHO954");
        refused(build(Some("MHO984"), None, Some("model = MHO984\n"), Some("MHO954")), "override MHO954");
        refused(build(Some("MHO984"), None, None, Some("MHO900")), "\"MHO900\" is not a model");
        refused(build(Some("MHO984"), None, Some("model = \n"), None), "\"\" is not a model");
        refused(build(Some("MHO984"), None, None, Some("MHO985")), "\"MHO985\" is not a model");
        refused(build(Some("MHO900"), None, None, None), "vendor.bin names \"MHO900\"");
        refused(build(Some("MHO964"), None, None, Some("MHO954")), "vendor.bin names \"MHO964\"");
        refused(build(Some("DHO924S"), None, None, Some("MHO984")), "another board");
        // planning takes the forced model, named as such, but never the family's name or an assumed one as a start
        let p = build(None, None, None, Some("MHO984"));
        assert_eq!(resolve(&p, Purpose::Plan).map(|a| (a.name(), a.proof)), Ok(("MHO984", Proof::Forced)));
        let p = build(None, None, None, Some("MHO900"));
        assert!(resolve(&p, Purpose::Plan).unwrap_err().contains("\"MHO900\" is not a model"));
        let p = build(None, None, None, None);
        assert_eq!(resolve(&p, Purpose::Plan).map(|a| (a.name(), a.proof)), Ok(("MHO954", Proof::Assumed)));
        // an unknown override is refused for planning too, not dropped for the vendor's model
        let p = build(Some("MHO984"), None, None, Some("XYZ"));
        assert!(resolve(&p, Purpose::Plan).unwrap_err().contains("\"XYZ\" is not a model"));
        // an offline plan: the model named or vendor.bin's, a label too, never an assumed one
        let d = |p: Platform| planned(&p).map(|a| (a.name(), a.proof, a.channels));
        assert_eq!(d(build(None, None, None, Some("MHO934"))), Ok(("MHO934", Proof::Forced, 4)));
        assert_eq!(d(build(Some("MHO984"), None, None, None)), Ok(("MHO984", Proof::Vendor, 4)));
        assert!(d(build(None, None, None, None)).unwrap_err().contains("only assumed"));
        assert_eq!(d(build(None, None, None, Some("MHO982"))), Ok(("MHO982", Proof::Forced, 2)));
        assert_eq!(d(build(Some("MHO994"), None, None, None)), Ok(("MHO994", Proof::Vendor, 4)));
    }

    // Break it catches: a label started, given a generator or LA port, or a two-input unit planned on CH3 or CH4.
    #[test]
    fn labels_are_identified_but_not_started() {
        for (m, inputs, mhz) in [("MHO982", 2, 800), ("MHO994", 4, 1000), ("MHO984D", 4, 1000)] {
            let p = build(Some(m), None, None, None);
            assert_eq!((p.caps.name.as_str(), p.caps.channels, p.caps.rated_bw_mhz), (m, inputs, mhz));
            assert_eq!(
                (p.caps.la, p.caps.generators, p.caps.ext_trig, p.source.clone()),
                (false, 0, false, Source::Vendor)
            );
            assert!(acquire(&p).unwrap_err().contains("label of the stock firmware only"), "{m}");
            assert!(acquire(&build(Some(m), None, None, Some("MHO984"))).is_err(), "{m} forced to a known model");
        }
        let plan = resolve(&build(Some("MHO982"), None, None, None), Purpose::Plan).unwrap();
        let masks: Vec<u32> = (1u32..16)
            .filter(|&mask| {
                let source = AnalogChannel::from_index(mask.trailing_zeros() as usize).unwrap();
                plan.fit(AcquisitionShape::from_mask(mask, source).unwrap()).is_ok()
            })
            .collect();
        assert_eq!(masks, [1, 2, 3]);
        // nothing a file or a forced model says gives a label or an unknown unit a port or a generator
        let on = "la = yes\nafg = yes\next_trig = yes\n";
        for (vendor, force) in
            [("MHO982", None), ("MHO982", Some("MHO984")), ("MHO964", None), ("MHO984", Some("MHO994"))]
        {
            let p = build(Some(vendor), Some(on), Some(on), force);
            assert_eq!((p.caps.la, p.caps.generators, p.caps.ext_trig), (false, 0, false), "{vendor} {force:?}");
        }
        for force in [None, Some("MHO984")] {
            let p = build(Some("MHO984"), Some("afg = no\nla = no\n"), Some(on), force);
            assert_eq!((p.caps.la, p.caps.generators, p.caps.ext_trig), (false, 0, false));
        }
    }

    // Break it catches: a `channels =` of either file, or a forced model, widening the inputs; a lower restriction
    // lost to the order the files and the force are applied in.
    #[test]
    fn a_channel_restriction_only_narrows() {
        let two = |p: &Platform| (p.caps.channels, acquire(p).map(|a| a.channels));
        assert_eq!(two(&build(Some("MHO984"), Some("channels = 2\n"), Some("channels = 4\n"), None)), (2, Ok(2)));
        assert_eq!(two(&build(Some("MHO984"), Some("channels = 4\n"), Some("channels = 2\n"), None)), (2, Ok(2)));
        assert_eq!(two(&build(Some("MHO984"), Some("channels = 2\n"), None, Some("MHO984"))), (2, Ok(2)));
        assert_eq!(two(&build(Some("MHO984"), None, Some("channels = 2\nmodel = MHO984\n"), None)), (2, Ok(2)));
        assert_eq!(
            two(&build(Some("MHO984"), Some("channels = 2\n"), Some("model = MHO984\nchannels = 4\n"), None)),
            (2, Ok(2))
        );
        let p = build(Some("MHO982"), None, Some("channels = 4\n"), Some("MHO984"));
        assert_eq!(p.caps.channels, 2, "a two-input unit stays one, forced or not");
        assert_eq!(resolve(&p, Purpose::Plan).map(|a| a.channels), Ok(2));
        let p = build(None, Some("channels = 2\n"), None, Some("MHO984"));
        assert_eq!(resolve(&p, Purpose::Plan).map(|a| a.channels), Ok(2));
        assert_eq!(two(&build(Some("MHO984"), None, None, None)), (4, Ok(4)));
    }

    // Break it catches: a misspelt, contradictory or mutable-file policy taken for a start, or `hardware` reported as
    // `model` or as wider.
    #[test]
    fn the_limits_policy_is_the_images_and_well_formed() {
        let p = build(Some("MHO954"), Some("model_limits = hardware\n"), None, None);
        let a = acquire(&p).unwrap();
        assert_eq!(a.policy, LimitsPolicy::Hardware);
        assert!(p.unit.contains(&"model_limits = hardware".to_string()) && p.warnings.is_empty(), "{:?}", p.warnings);
        assert!(a
            .line()
            .ends_with("model limits: hardware, no wider than the model's (no setting beyond them is qualified)"));
        assert_eq!((a.channels, a.selector()), (4, 14), "hardware is no wider");
        for same in ["model_limits = model\n", "model_limits = model\nmodel_limits = model # again\n", ""] {
            assert_eq!(
                acquire(&build(Some("MHO954"), Some(same), None, None)).map(|a| a.policy),
                Ok(LimitsPolicy::Model)
            );
        }
        for bad in [
            "model_limits = Hardware\n",
            "model_limits = \n",
            "model_limits = model, hardware\n",
            "model_limits = hardware\nmodel_limits = model\n",
            "model_limits = model\nmodel_limits = bogus\nmodel_limits = model\n",
        ] {
            let p = build(Some("MHO954"), Some(bad), None, None);
            assert!(acquire(&p).unwrap_err().contains("model_limits"), "{bad:?}");
            assert!(planned(&p).is_err(), "{bad:?}");
        }
        for conf in ["model_limits = hardware\n", "model_limits = model\n"] {
            let p = build(Some("MHO954"), Some("model_limits = model\n"), Some(conf), None);
            assert!(acquire(&p).unwrap_err().contains("is the image's alone"), "{conf:?}");
            assert!(!p.experimental(), "never an applied override");
        }
    }

    // Break it catches: a hand-over of another model, of the effective rather than the model's selector, or of an
    // input the unit does not have taken by the screen.
    #[test]
    fn a_hand_over_must_be_of_this_identity() {
        let a = acquire(&build(Some("MHO984"), Some("channels = 2\n"), None, None)).unwrap();
        let ch1 = AcquisitionShape::Single(AnalogChannel::Ch1);
        assert_eq!(a.check_handover("MHO984", 17, ch1), Ok(()));
        assert!(a.check_handover("MHO954", 17, ch1).unwrap_err().contains("of an MHO954"));
        assert!(a.check_handover("MHO984", 14, ch1).unwrap_err().contains("selector 14"));
        let ch3 = AcquisitionShape::Single(AnalogChannel::Ch3);
        assert!(a.check_handover("MHO984", 17, ch3).unwrap_err().contains("CH3 is not an input"));
    }

    // Break it catches: a malformed or unreadable identity input passed over by an acquisition: a missing `=`, an
    // invalid capability, an unexpected key in the image's unit file, a file that is there but unreadable or not
    // UTF-8, an explicit limits file that is missing, a source other than the unit's own.
    #[test]
    fn faulty_or_substituted_sources_refuse_an_acquisition() {
        let refused = |p: &Platform, why: &str| {
            let e = acquire(p).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        };
        refused(&build(Some("MHO984"), Some("channels = 3\n"), None, None), "channels");
        refused(&build(Some("MHO984"), Some("model = MHO984\n"), None, None), "model is not a capability key");
        refused(&build(Some("MHO984"), Some("model_limits hardware\n"), None, None), "no '='");
        refused(&build(Some("MHO984"), None, Some("channels 2\n"), None), "no '='");
        refused(&build(Some("MHO984"), None, Some("la = maybe\n"), None), "not yes/no");
        refused(&build(Some("MHO984"), None, Some("channels = 1\n"), None), "channels");
        for bad in [
            "mem.1ch = lots",
            "mem.2ch = NaN",
            "mem.4ch = 999",
            "mem.1ch = 1000.5",
            "mem.3ch = 1000",
            "adc.clock_hz = broken",
            "model = MHO984\nmodel = MHO984",
        ] {
            let p = build(Some("MHO984"), None, Some(bad), None);
            assert!(acquire(&p).is_err() && planned(&p).is_err(), "{bad}");
        }
        let p = build(Some("MHO984"), None, Some("mem.1ch = 2.5e3"), None);
        assert_eq!(p.limits.mem(1, false), 2500);
        assert!(acquire(&p).is_ok() && planned(&p).is_ok());

        let d = std::env::temp_dir().join(format!("oos-identity-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("limits.conf")).unwrap();
        std::fs::write(d.join("vendor.bin"), vendor("MHO984")).unwrap();
        std::fs::write(d.join("unit.conf"), b"la = \xff\n").unwrap();
        let path = |n: &str| d.join(n).to_string_lossy().into_owned();
        let (dir, unit, limits) = (d.to_string_lossy().into_owned(), path("unit.conf"), path("limits.conf"));
        let p = Platform::detect_from(&dir, &unit, &limits, None, Vec::new(), None);
        assert_eq!(p.vendor_model.as_deref(), Some("MHO984"));
        assert!(p.faults.iter().any(|f| f.contains("unit.conf: not UTF-8")), "{:?}", p.faults);
        assert_eq!(p.substituted.len(), 3, "{:?}", p.substituted);
        assert!(acquire(&p).unwrap_err().contains("an acquisition takes the unit's own sources only"));
        let mut own = p.clone();
        own.substituted.clear();
        assert!(acquire(&own).unwrap_err().contains("not UTF-8"));
        let p = Platform::detect_sources(&dir, &limits, false, None);
        assert!(p.faults.iter().any(|f| f.starts_with(&limits)), "a directory is no limits file: {:?}", p.faults);
        let missing = path("none.conf");
        assert!(Platform::detect_sources(&dir, &missing, true, None).faults.iter().any(|f| f.starts_with(&missing)));
        assert!(!Platform::detect_sources(&dir, &missing, false, None).faults.iter().any(|f| f.starts_with(&missing)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    // Break it catches: a recording of the stock system replayed on another model, on an input the unit lacks, or
    // its generator link set up where the unit's capabilities have no generator.
    #[test]
    fn a_recording_drives_only_its_own_model_and_inputs() {
        let a = acquire(&build(Some("MHO984"), Some("channels = 2\nafg = no\n"), None, None)).unwrap();
        assert_eq!(a.check_recording("MHO984", 2), Ok(()));
        assert_eq!(a.check_recording("mho984 ", 1), Ok(()));
        assert!(a.check_recording("MHO954", 1).unwrap_err().contains("of an \"MHO954\""));
        assert!(a.check_recording("MHO984", 3).unwrap_err().contains("CH3 is not an input"));
        assert!(a.check_recording("MHO984", 0).is_err());
        assert_eq!(a.generators, 0, "afg = no in the image");
        assert_eq!(acquire(&build(Some("MHO984"), None, None, None)).map(|a| a.generators), Ok(2));
    }
}
