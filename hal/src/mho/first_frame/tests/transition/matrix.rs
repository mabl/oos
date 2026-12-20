// Copyright (C) 2026 NixOOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Compare every ordered pair of fitted layouts, including the same mask with a different comparator.

use super::*;

// Each row gives the mode, mux inputs, gain banks by quarter, fine-gain banks and clock bank.
fn mode(mask: u32) -> (usize, [usize; 2], [usize; 4], [usize; 4], usize) {
    let pair = |n, a, b| (n, [a, b], [a, b, a, b], [a, a, b, b], 0);
    match mask {
        1 | 2 | 4 | 8 => {
            let i = mask.trailing_zeros() as usize;
            (i, [i; 2], [i; 4], [i; 4], i)
        }
        3 => pair(4, 0, 1),
        5 => pair(5, 0, 2),
        9 => pair(6, 0, 3),
        6 => pair(7, 1, 2),
        10 => pair(8, 1, 3),
        12 => pair(9, 2, 3),
        7 | 11 | 13 | 14 | 15 => (10, [4, 5], [0, 1, 2, 3], [0, 1, 2, 3], 0),
        _ => unreachable!(),
    }
}

fn check_adc(io: &Board, old: Scope, mask: u32) {
    let bridge = writes_to(io, 0x3000);
    let replay = old.mask() != mask;
    let single = mask.count_ones() == 1;
    let steps = 1 + usize::from(replay);
    assert_eq!(writes_to(io, 0x1574), vec![u32::from(single); steps]);
    let waits = io.log.iter().filter(|&&e| e == ('s', 20_000, 0)).count();
    assert_eq!(waits, if single { steps } else { 0 });
    assert!(writes_to(io, 0x1014).is_empty() && writes_to(io, 0x1018).is_empty());
    // Two brackets per entering input, one sync for a mask change, then preprocessing reset.
    // Compare every write: an extra reset pulse disappears from the final shadow.
    let entering = (mask & !old.mask()).count_ones();
    let mut pulses = [0x100, 0, 0x100, 0].repeat(entering as usize);
    if replay {
        pulses.extend([0, 2, 0]);
    }
    pulses.extend([0x20, 0]);
    assert_eq!(writes_to(io, 0x1000), pulses);
    assert!(writes_to(io, 0x4004).is_empty());
    assert_eq!(writes_to(io, 0x4080), [0x1000_0000]);
    if !replay {
        assert!(bridge.is_empty() && writes_to(io, 0x1058).is_empty());
        return;
    }
    // Exactly 48 writes and two clock reads. Compare both strobe edges for every transaction.
    let (selector, mux, gain, fine, clock) = mode(mask);
    let mut commands = Vec::new();
    let mut write = |unit: usize, reg: usize, data: usize| {
        let wire = data as u16
            ^ match reg {
                4 | 5 => 0x8080,
                9 => 0x2720,
                0x54 => 0x1041,
                0x55 => 4,
                _ => 0,
            };
        commands.push((1u32 << (24 + unit)) | (reg as u32) << 16 | u32::from(wire));
    };
    for u in 0..2 {
        let [a, b] = [[0x8421, 0], [0x0842, 1], [0x2108, 4], [0x1084, 2], [0x0821, 1], [0x1108, 2]][mux[u]];
        write(u, 0x54, a);
        write(u, 0x55, b);
    }
    write(0, 9, 17);
    write(1, 9, 18);
    let packed = fine.iter().enumerate().fold(0, |w, (i, &bank)| w | (bank as u32 * 0x55) << (8 * i));
    assert_eq!(writes_to(io, 0x1058), [packed]);
    for q in if mask.count_ones() == 2 { [0, 2, 1, 3] } else { [0, 1, 2, 3] } {
        for i in [q, q + 4, q + 8, q + 12] {
            write(i / 8, 0x15 + 8 * (i % 8), 16 * gain[q] + i);
        }
    }
    for i in 0..16 {
        write(i / 8, 0x14 + 8 * (i % 8), 16 * selector + i);
    }
    for u in 0..2 {
        let a = 8 * clock + 4 * u;
        // The first pass replaces the low byte, keeping the previous clock bank's high byte.
        let prior = 8 * mode(old.mask()).4 + 4 * u;
        write(u, 4, a | ((prior + 2) << 8));
        write(u, 5, (a + 1) | ((prior + 3) << 8));
        write(u, 4, a | ((a + 2) << 8));
        write(u, 5, (a + 1) | ((a + 3) << 8));
    }
    for u in 0..2 {
        let address = (1 << (24 + u)) | (1 << 16);
        commands.extend([address | (20 + 10 * u + clock as u32), address | (1 << 23)]);
    }
    let expected: Vec<_> = commands.into_iter().flat_map(|w| [w | (1 << 26), w]).collect();
    assert_eq!(bridge, expected);
    assert_eq!(io.log.iter().filter(|&&(op, reg, _)| op == 'r' && reg == 0x3004).count(), 2);
}

fn check_edge(io: &Board, from: AcquisitionShape, target: AcquisitionShape) {
    // Zero comparator centre, 15,000,001 nV of hysteresis, gains 1.25, 1.75, 1.125 and 1.375.
    let banks = [
        (0x2004, 0x78f7_8000, 0x8000_8708),
        (0x200c, 0x7afa_8000, 0x8000_8505),
        (0x20b8, 0x782f_8000, 0x8000_87d0),
        (0x20c0, 0x799b_8000, 0x8000_8664),
    ];
    let source = target.trigger().index();
    let mut expected = Vec::new();
    for i in (0..4).filter(|&i| i != source).chain([source]) {
        if target.mask() & (1 << i) != 0 {
            let (reg, a, b) = banks[i];
            expected.extend([(reg, a), (reg + 4, b)]);
        }
    }
    let levels: Vec<_> = io
        .log
        .iter()
        .filter_map(|&(op, reg, word)| {
            (op == 'w' && banks.iter().any(|&(r, _, _)| reg == r || reg == r + 4)).then_some((reg, word))
        })
        .collect();
    assert_eq!(levels, expected);
    let routes = [0x00aa_4100, 0x00aa_4302, 0x00aa_4504, 0x00aa_4706];
    let route = routes[source];
    assert_eq!(writes_to(io, 0x201c), [routes[from.trigger().index()], route, route]);
    assert_eq!(writes_to(io, 0x2034), [0]);
    assert_eq!(writes_to(io, 0x208c), [0x8000 + 4 * source as u32]);
}

fn check_layout(io: &Board, old: Scope, new: Scope, fresh: Scope) {
    let mask = fresh.mask();
    let active: Vec<usize> = (0..4).filter(|i| mask & (1 << i) != 0).collect();
    let n = active.len();
    let lanes = n.next_power_of_two();
    assert_eq!(new.lanes() as usize, lanes);
    // 10 kpoints per lane at 5 MSa/s. Three inputs still allocate and delay all four lanes.
    assert_eq!(writes_to(io, 0x10d0), [0]);
    assert_eq!(writes_to(io, 0x10d8), [50]);
    assert_eq!(writes_to(io, 0x10d4), [0]);
    assert_eq!(writes_to(io, 0x10e4), [10_000]);
    assert_eq!(writes_to(io, 0x10e0), [512 * lanes as u32]);
    assert_eq!(writes_to(io, 0x4050), [5000]);
    assert_eq!(writes_to(io, 0x4054), [5000]);
    let mut fine = vec![0xc000_0000];
    fine.extend((0..lanes).map(|i| 0xc000_0007 | (1 << (16 + i))));
    assert_eq!(writes_to(io, 0x1128), fine);
    assert_eq!(
        new.s1080,
        match n {
            1 => 0x01e0_0000 | (old.s1080 & 0xffff),
            2 => 0x00f0_00f0,
            _ => 0x0078_0078,
        }
    );
    assert_eq!(new.s1084, if n < 3 { old.s1084 } else { 0x0078_0078 });
    assert_eq!(writes_to(io, 0x1080), [new.s1080]);
    assert_eq!(writes_to(io, 0x1084), [new.s1084]);
    let mut gain = old.fpga.s105c.to_le_bytes();
    for i in 0..4 {
        let channel = if n < 3 { active[i % n] } else { i };
        let coarse = if n < 3 { active[i * n / 4] } else { i };
        if active.contains(&coarse) {
            gain[i] = if coarse < 2 { 0x55 } else { 0xaa };
        }
        let word = if active.contains(&channel) { [1280, 1792, 1152, 1408][channel] } else { 0 };
        for register in [spu::MAIN_GAINS[i], spu::ZOOM_GAINS[i]] {
            assert_eq!(writes_to(io, register), [word]);
        }
    }
    assert_eq!(new.fpga.s105c.to_le_bytes(), gain);
    assert_eq!(writes_to(io, 0x105c).last(), Some(&new.fpga.s105c));
    assert_eq!(
        CarriedDifferences::between(old, fresh.shape),
        CarriedDifferences {
            delay_low: new.s1080 != fresh.s1080,
            delay_second: new.s1084 != fresh.s1084,
            omitted_gain: new.fpga.s105c != fresh.fpga.s105c,
        }
    );
    // Compare every other shadow, including the trigger route and the dispatched mask.
    let fpga = Fpga { s105c: new.fpga.s105c, ..fresh.fpga };
    assert_eq!(new, Scope { fpga, s1080: new.s1080, s1084: new.s1084, ..fresh });
}

fn dispatch(rig: &mut Rig) -> Scope {
    let mut io = Board::default();
    let target = rig.session.snapshot().shape;
    let v = target.view(&FIRST_HORIZONTAL, Processing::Normal, RateCells::STANDARD).unwrap();
    rig.session.arm(&mut io, CaptureRange::new(v.cap, 0, NonZeroU32::MIN).unwrap()).unwrap();
    assert_eq!(writes_to(&io, 0x4008).last().unwrap() & 15, target.mask());
    rig.session.idle(&mut io);
    rig.session.snapshot()
}

#[test]
fn a_new_source_uses_its_own_level_and_keeps_the_programmed_holdoff() {
    with_lock("layout-levels", |lock, _| {
        let mut rig = Rig::new(lock);
        let mut io = Board::default();
        let initial = view(&FIRST_HORIZONTAL).unwrap();
        let holdoff = 500_000_000;
        rig.session.configured().unwrap().set_holdoff(&mut io, holdoff, Sweep::Normal, &initial).unwrap();
        let target = shape(9, 3);
        let h = Horizontal { timebase_fs: 2_000_000_000, ..FIRST_HORIZONTAL };
        let v = target.view(&h, Processing::Normal, RateCells::STANDARD).unwrap();
        assert_eq!(v.rate, RATE_MAX);
        let cal = inputs(target);
        let retained = Settings { offset_nv: -100_000_000, sweep: Sweep::Auto, ..settings() };
        let entering = Settings {
            vertical: Vertical { coupling: Coupling::Ac, ..FIRST },
            offset_nv: 0,
            level_nv: 50_000_000,
            sweep: Sweep::Auto,
        };
        let filter = EdgeFilter { coupling: EdgeCoupling::Ac, noise_reject: true };
        let trigger = Trigger::Edge { slope: Slope::Falling, filter };
        let mut io = Board::default();
        rig.session
            .configured()
            .unwrap()
            .transition(
                &mut io,
                (4, &(crate::mho::target::MHO.limits)()),
                (&mut rig.adc, &mut rig.afe),
                [Some(settings()), None, None, None],
                target,
                [Some((cal[0].as_ref().unwrap(), retained)), None, None, Some((cal[3].as_ref().unwrap(), entering))],
                v,
                trigger,
            )
            .unwrap();
        assert_eq!(rig.session.trigger(), trigger);
        assert_eq!(rig.session.snapshot().holdoff, Some(holdoff));
        assert_eq!(rig.afe[3].words[7] & DC_COUPLING, 0);
        assert_eq!(io.afe.iter().filter(|a| a.0 == 0).map(|a| a.1).collect::<Vec<_>>(), [OFFSET_DAC]);
        assert_eq!(writes_to(&io, 0x10d0), [0x8004]);
        for (i, pair) in [(0, levels(&retained, 1.25)), (3, filter.levels(&entering, 1.375).words())] {
            let a = trig::LEVEL_A[i];
            assert_eq!(writes_to(&io, a), [pair.0]);
            assert_eq!(writes_to(&io, a + 4), [pair.1]);
        }
    });
}

#[test]
fn swapping_the_pair_source_rebases_fine_delay_without_replaying_the_adc() {
    with_lock("layout-pair-delay", |lock, _| {
        let mut rig = Rig::start(lock, shape(9, 3), 0);
        let h = Horizontal { timebase_fs: 2_000_000_000, delay_fs: 1_000_000, ..FIRST_HORIZONTAL };
        // Establish the requested time base and delay on CH4 before changing only the source.
        for (source, last) in [(3, 7), (0, 6), (3, 7)] {
            let target = shape(9, source);
            let cal = inputs(target);
            let v = target.view(&h, Processing::Normal, RateCells::STANDARD).unwrap();
            assert_eq!(v.rate, 500_000_000);
            let old = rig.session.snapshot();
            let mut io = Board::default();
            rig.session
                .configured()
                .unwrap()
                .transition(
                    &mut io,
                    (4, &(crate::mho::target::MHO.limits)()),
                    (&mut rig.adc, &mut rig.afe),
                    [Some(settings()), None, None, Some(settings())],
                    target,
                    cal.each_ref().map(|c| c.as_ref().map(|c| (c, settings()))),
                    v,
                    Trigger::Edge { slope: Slope::Rising, filter: EdgeFilter::default() },
                )
                .unwrap();
            check_adc(&io, old, 9);
            check_edge(&io, old.shape, target);
            assert!(io.afe.is_empty() && io.gears.is_empty());
            assert_eq!(writes_to(&io, 0x10d0), [0x8004]);
            assert_eq!(writes_to(&io, 0x10d8), [1]);
            assert_eq!(writes_to(&io, 0x10e0), [1024]);
            assert_eq!(writes_to(&io, 0x1128), [0xc000_0000, 0xc001_0007, 0xc002_0000 | last]);
        }
    });
}

#[test]
fn all_fitted_mask_and_source_transitions() {
    for (fitted, count) in [(2, 16), (4, 1024)] {
        let mut states = Vec::new();
        for mask in 1..1 << fitted {
            for i in 0..fitted {
                if mask & (1 << i) != 0 {
                    states.push(shape(mask, i));
                }
            }
        }
        let mut checked = 0;
        for &target in &states {
            let cal = inputs(target);
            let (fresh, adc, afe) = with_lock("fresh-layout", |lock, _| {
                let mut rig = Rig::start(lock, target, 0);
                (dispatch(&mut rig), rig.adc, rig.afe)
            });
            for &from in &states {
                with_lock("change-layout", |lock, _| {
                    let mut rig = Rig::start(lock, from, 0);
                    let old = dispatch(&mut rig);
                    let prior = rig.afe;
                    let mut io = Board::default();
                    rig.change(&mut io, fitted, target, &cal).unwrap();
                    assert!(io.reads.is_empty());
                    check_adc(&io, old, target.mask());
                    check_edge(&io, from, target);
                    assert_eq!(rig.adc, adc);
                    let entering = target.mask() & !from.mask();
                    for i in 0..4 {
                        let writes = entering & (1 << i) != 0;
                        assert_eq!(io.afe.iter().any(|a| a.0 == i), writes);
                        assert_eq!(io.gears.iter().any(|g| g.0 == i), writes);
                        assert_eq!(rig.afe[i], if writes { afe[i] } else { prior[i] });
                    }
                    for &(_, reg, word) in &io.afe {
                        match reg {
                            0x2a => assert_eq!(word & (1 << 9), 0),
                            0x2b => assert_eq!(word & 0x1300, 0),
                            6 | 7 | 0x20..=0x37 => (),
                            _ => panic!("unexpected front-end register {reg}"),
                        }
                    }
                    check_layout(&io, old, dispatch(&mut rig), fresh);
                });
                checked += 1;
            }
        }
        assert_eq!(checked, count);
    }
}
