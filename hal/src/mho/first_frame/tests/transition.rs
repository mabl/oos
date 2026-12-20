// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
use crate::mho::tpu::Slope;
use session::transition::CarriedDifferences;

mod matrix;

fn shape(mask: u32, source: usize) -> AcquisitionShape {
    AcquisitionShape::from_mask(mask, AnalogChannel::from_index(source).unwrap()).unwrap()
}

fn inputs(shape: AcquisitionShape) -> [Option<Cal>; 4] {
    let mut payload = vec![0; 0x790];
    for mode in 0..11 {
        let base = 0x70 * mode;
        for i in 0..16 {
            payload[base + 2 * i] = (16 * mode + i) as u8;
            if mode < 4 {
                payload[base + 0x20 + 2 * i] = (16 * mode + i) as u8;
                payload[0x4d0 + 0x40 * mode + 4 * i] = mode as u8;
            }
        }
        if mode < 4 {
            for i in 0..8 {
                payload[base + 0x40 + 2 * i] = (8 * mode + i) as u8;
            }
            payload[base + 0x200] = (20 + mode) as u8;
            payload[base + 0x204] = (30 + mode) as u8;
        }
    }
    payload[0x50] = 17;
    payload[0x52] = 18;
    let mode = match shape {
        AcquisitionShape::Single(ch) => ChannelAdc::Single(start::mode_fields(&payload, ch).unwrap()),
        AcquisitionShape::Pair(_) => {
            ChannelAdc::Pair(start::pair_fields(&payload, shape.pair_inputs().unwrap()).unwrap())
        }
        AcquisitionShape::Quad(_) => ChannelAdc::Quad(start::quad_fields(&payload).unwrap()),
    };
    std::array::from_fn(|i| {
        (shape.mask() & (1 << i) != 0).then(|| {
            let mut cal = test_cal();
            cal.selection.channel = i;
            cal.record.gain = 1.25 + 0.5 * i as f64;
            cal.adc = mode.clone();
            cal
        })
    })
}

struct Rig {
    session: Session,
    adc: Shadows,
    afe: [AfeShadow; 4],
}

impl Rig {
    fn new(lock: crate::mho::lock::Lock) -> Self {
        Self::start(lock, shape(1, 0), 0)
    }

    fn start(lock: crate::mho::lock::Lock, target: AcquisitionShape, adjust: u32) -> Self {
        let mut session = Session::new(lock);
        session.require_power_cleanup().unwrap();
        let mut adc = Shadows { logical: [[0; 128]; 2], written: [[None; 128]; 2] };
        let mut fpga = Fpga { adjust, s105c: 0x5555_5555, ..Fpga::default() };
        // Start every input with low impedance deselected, including those outside the initial layout.
        let registers = afe_shadows(&[0, 2, 3, 4, 5, 6]);
        let mut afe =
            std::array::from_fn(|i| AfeShadow::from_registers(AnalogChannel::from_index(i).unwrap(), &registers));
        let mut io = Board::default();
        let cal = inputs(target);
        let s = settings();
        if let AcquisitionShape::Single(ch) = target {
            let i = ch.index();
            let (report, result) = session.start_single(
                &mut io,
                (cal[i].as_ref().unwrap(), &s, &FIRST_HORIZONTAL),
                (&mut adc, &mut fpga),
                &afe[i],
            );
            result.unwrap();
            afe[i] = AfeShadow::from_registers(ch, &report.afe_input);
        } else {
            let mut active = [None; 4];
            let mut lanes = [None; 4];
            for (lane, ch) in target.active() {
                active[lane] = Some(afe[ch.index()]);
                lanes[lane] = Some((cal[ch.index()].as_ref().unwrap(), &s));
            }
            session.start_group(&mut io, target, lanes, &FIRST_HORIZONTAL, (&mut adc, &mut fpga), &mut active).unwrap();
            for (lane, ch) in target.active() {
                afe[ch.index()] = active[lane].unwrap();
            }
        }
        Self { session, adc, afe }
    }

    fn change(
        &mut self,
        io: &mut Board,
        fitted: usize,
        target: AcquisitionShape,
        cal: &[Option<Cal>; 4],
    ) -> Result<(), String> {
        let current = self.session.snapshot().mask();
        self.session.configured()?.transition(
            io,
            (fitted, &(crate::mho::target::MHO.limits)()),
            (&mut self.adc, &mut self.afe),
            std::array::from_fn(|i| (current & (1 << i) != 0).then(settings)),
            target,
            cal.each_ref().map(|c| c.as_ref().map(|c| (c, settings()))),
            target.view(&FIRST_HORIZONTAL, Processing::Normal, RateCells::STANDARD)?,
            Trigger::Edge { slope: Slope::Rising, filter: EdgeFilter::default() },
        )
    }
}

#[test]
fn refusal_precedes_the_first_front_end_write() {
    with_lock("layout-refusal", |lock, _| {
        let mut rig = Rig::new(lock);
        let target = shape(15, 3);
        let mut io = Board::default();
        let before = (rig.session.snapshot(), rig.afe, rig.adc.clone());
        assert!(rig.change(&mut io, 2, target, &inputs(target)).is_err());
        assert!(rig.change(&mut io, 4, target, &inputs(shape(7, 1))).is_err());
        let mut bad = inputs(target);
        bad[3].as_mut().unwrap().record.gain = 0.0;
        assert!(rig.change(&mut io, 4, target, &bad).is_err());
        bad[3] = inputs(shape(8, 3))[3].take();
        assert!(rig.change(&mut io, 4, target, &bad).is_err());
        rig.adc.logical[1][0x15] ^= 0x80;
        assert!(rig.change(&mut io, 4, target, &inputs(target)).is_err());
        rig.adc.logical[1][0x15] ^= 0x80;
        for i in 0..4 {
            rig.afe[i].words[0x2f] |= 1;
            assert!(rig.change(&mut io, 4, target, &inputs(target)).is_err());
            rig.afe[i].words[0x2f] &= !1;
        }
        assert!(io.log.is_empty());
        assert_eq!((rig.session.snapshot(), rig.afe, rig.adc.clone()), before);
        rig.change(&mut io, 4, target, &inputs(target)).unwrap();
        assert!(rig.session.retire(&mut io).is_ok());
    });
}

#[test]
fn only_a_configured_normal_edge_session_can_change_layout() {
    with_lock("layout-boundary", |lock, _| {
        let mut rig = Rig::new(lock);
        let mut io = Board::default();
        let target = shape(2, 1);
        let cal = inputs(target);
        let high = Horizontal { timebase_fs: 1_000_000_000, ..FIRST_HORIZONTAL };
        let edge = rig.session.trigger();
        let pulse = Trigger::Pulse {
            pulse: Pulse::new(PulsePolarity::Positive, PulseWhen::Greater, (1_000_000, 2_000_000)).unwrap(),
            noise_reject: false,
        };
        let normal = view(&FIRST_HORIZONTAL).unwrap();
        let fast = target.view(&high, Processing::Normal, RateCells::HIGH).unwrap();
        let peak = target.view(&FIRST_HORIZONTAL, Processing::Peak, RateCells::STANDARD).unwrap();
        assert_eq!(fast.rate, SINGLE_HIGH_RATE);
        for (v, trigger) in [(fast, edge), (normal, pulse), (peak, edge)] {
            assert!(rig
                .session
                .configured()
                .unwrap()
                .transition(
                    &mut io,
                    (4, &(crate::mho::target::MHO.limits)()),
                    (&mut rig.adc, &mut rig.afe),
                    [Some(settings()), None, None, None],
                    target,
                    cal.each_ref().map(|c| c.as_ref().map(|c| (c, settings()))),
                    v,
                    trigger,
                )
                .is_err());
        }
        assert!(io.log.is_empty());
        let range = CaptureRange::new(normal.cap, 0, NonZeroU32::MIN).unwrap();
        rig.session.arm(&mut io, range).unwrap();
        assert!(rig.session.configured().is_err());
        rig.session.armed().unwrap().read(&mut io, 1).unwrap();
        assert!(rig.session.configured().is_err());
        rig.session.idle(&mut io);
        rig.change(&mut io, 4, target, &cal).unwrap();
    });
}

#[test]
fn a_partial_application_invalidates_the_session() {
    for mut io in [
        Board { invalid_clock: true, ..Board::default() },
        Board { gear_fail: true, ..Board::default() },
        Board { afe_fail: Some(OFFSET_DAC), ..Board::default() },
    ] {
        with_lock("layout-failure", |lock, path| {
            let mut rig = Rig::new(lock);
            let before = (rig.session.snapshot(), rig.afe, rig.adc.clone());
            let target = shape(3, 1);
            assert!(rig.change(&mut io, 4, target, &inputs(target)).is_err());
            assert!(!io.log.is_empty());
            assert_eq!((rig.session.snapshot(), rig.afe, rig.adc.clone()), before);
            assert!(rig.session.configured().is_err());
            assert!(rig.session.arm(&mut io, CaptureRange::new(1, 0, NonZeroU32::MIN).unwrap()).is_err());
            assert!(writes_to(&io, 0x4004).is_empty() && io.reads.is_empty());
            assert!(!rig.session.can_request_stop());
            let count = io.log.len();
            let retired = rig.session.retire(&mut io);
            let after_retire = io.log.len();
            let mut off = false;
            let result = rig.session.shutdown(Some(&mut io), || {
                assert!(crate::mho::lock::take(path, "another owner").is_err());
                off = true;
                Ok("power-off requested".into())
            });
            assert!(off, "retire: {retired:?}, shutdown: {result:?}");
            assert!(retired.is_err());
            assert_eq!(after_retire, count);
            assert_eq!(result.unwrap(), "power-off requested");
            assert!(rig.session.shutdown(Some(&mut io), || panic!("duplicate power-off")).is_err());
        });
    }
}

#[test]
fn a_short_read_never_reaches_layout_configuration() {
    with_lock("layout-read", |lock, _| {
        let mut rig = Rig::new(lock);
        let mut io = Board { short: 1, ..Board::default() };
        let range = CaptureRange::new(view(&FIRST_HORIZONTAL).unwrap().cap, 0, NonZeroU32::MIN).unwrap();
        rig.session.arm(&mut io, range).unwrap();
        assert!(rig.session.armed().unwrap().read(&mut io, 1).is_err());
        rig.session.idle(&mut io);
        let count = io.log.len();
        let target = shape(3, 0);
        assert!(rig.change(&mut io, 4, target, &inputs(target)).is_err());
        assert!(rig.session.arm(&mut io, range).is_err());
        assert_eq!(io.log.len(), count);
    });
}

#[test]
fn intervening_layouts_keep_delay_and_gain_history() {
    with_lock("layout-history", |lock, _| {
        let mut rig = Rig::new(lock);
        let mut io = Board::default();
        let clean = CarriedDifferences::default();
        let pair = CarriedDifferences { delay_second: true, ..clean };
        let single = CarriedDifferences { delay_low: true, delay_second: true, ..clean };
        let triple = CarriedDifferences { omitted_gain: true, ..clean };
        for (mask, expected) in [(15, &clean), (7, &triple), (3, &pair), (5, &pair), (1, &single), (2, &single)] {
            let target = shape(mask, if mask == 2 { 1 } else { 0 });
            let old = rig.session.snapshot();
            assert_eq!(&CarriedDifferences::between(old, target), expected);
            rig.change(&mut io, 4, target, &inputs(target)).unwrap();
            let now = rig.session.snapshot();
            assert_eq!(now.s1084, 0x0078_0078);
            if mask == 7 {
                assert_eq!(now.fpga.s105c >> 24, 0xaa);
            }
            if target.lanes() < 4 {
                assert_eq!(now.s1080 & 0xffff, 240);
            }
        }
    });
}

#[test]
fn low_rate_with_high_rate_history_cannot_change_layout() {
    for (mask, adjust) in [(1, 0x11), (3, 0x10)] {
        with_lock("layout-low", |lock, _| {
            let mut rig = Rig::start(lock, shape(mask, 0), 0x10);
            let scope = rig.session.snapshot();
            assert_eq!(scope.fpga.adjust, adjust);
            let mut io = Board::default();
            let target = shape(15, 3);
            assert!(rig.change(&mut io, 4, target, &inputs(target)).is_err());
            assert!(io.log.is_empty());
            assert_eq!(rig.session.snapshot(), scope);
        });
    }
}
