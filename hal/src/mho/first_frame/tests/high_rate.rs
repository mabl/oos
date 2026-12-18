// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

#[test]
fn missing_calibration_uploads_nominal_unity_without_setting_bypass() {
    with_lock("no-stray", |_, path| {
        let h = Horizontal { timebase_fs: 1_000_000_000, ..FIRST_HORIZONTAL };
        let vertical = Vertical { band: Band::Limit20, ..FIRST };
        let settings = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Normal, vertical };
        for i in 0..4 {
            let ch = AnalogChannel::from_index(i).unwrap();
            let table = StrayTable::read(ch, path.parent().unwrap()).unwrap();
            assert!(table.uncorrected());
            let mut cal = test_cal();
            cal.selection = calfiles::select(2, false, i, vertical.scale_nv).unwrap();
            cal.adc = ChannelAdc::Single(SingleMode::fixture(ch, test_adc_fields()));
            let mut board = Board::default();
            let mut adc = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
            let (_, result) = start_with_stray(
                &mut board,
                &cal,
                &settings,
                (&h, Some(&table)),
                &mut adc,
                &mut Fpga::default(),
                &[],
                &Overrides::default(),
                false,
            );
            let (scope, _) = result.unwrap();
            assert_eq!(scope.fpga.adjust, 0x10, "defaults still go through the correction path");
            let slots = [3, 7, 11, 15, 2, 6, 10, 14, 1, 5, 9, 13, 0, 4, 8, 12];
            for (data, select, code) in [(0x155c, 0x1568, 0x4000), (0x1560, 0x156c, 0), (0x1564, 0x1570, 0)] {
                assert_eq!(writes_to(&board, data), [code; 32]);
                let expected: Vec<_> = slots.into_iter().cycle().take(32).flat_map(|slot| [1 << slot, 0]).collect();
                assert_eq!(writes_to(&board, select), expected);
            }
        }
    });
}

#[test]
fn one_gigasample_start_and_reconfigure_upload_every_slot_in_wire_order() {
    let high = Horizontal { timebase_fs: 1_000_000_000, ..FIRST_HORIZONTAL };
    let low = Horizontal { timebase_fs: 2_000_000_000, ..high };
    let vertical = Vertical { band: Band::Limit20, ..FIRST };
    let settings = Settings { offset_nv: 0, level_nv: 0, sweep: Sweep::Normal, vertical };
    for i in 0..4 {
        let ch = AnalogChannel::from_index(i).unwrap();
        let payload: Vec<u8> = (0..19 * 48u32).flat_map(u32::to_le_bytes).collect();
        let stream = crate::dho::calfile::build(&payload, (2026, 12, 6, 12, 0, 0));
        let table = StrayTable::from_stream(ch, &stream).unwrap();
        let mut cal = test_cal();
        cal.selection = calfiles::select(2, false, i, vertical.scale_nv).unwrap();
        cal.adc = ChannelAdc::Single(SingleMode::fixture(ch, test_adc_fields()));
        let mut board = Board::default();
        let mut adc = Shadows { logical: [[0; 0x80]; start::UNITS], written: [[None; 0x80]; start::UNITS] };
        let mut fpga = Fpga::default();
        let (_, result) = start_with_stray(
            &mut board,
            &cal,
            &settings,
            (&high, Some(&table)),
            &mut adc,
            &mut fpga,
            &[],
            &Overrides::default(),
            false,
        );
        let (mut scope, view) = result.unwrap();
        assert_eq!(view.rate, SINGLE_HIGH_RATE);
        assert_eq!(writes_to(&board, 0x10d0), [0x8004]);
        assert_eq!(writes_to(&board, 0x10d8), [1]);
        assert_eq!(writes_to(&board, 0x10d4), [0]);
        assert_eq!(writes_to(&board, 0x1328), [0x10060]);
        assert!(!board.log.iter().any(|&(op, reg, _)| op == 'w' && reg == 0x109c));
        assert_eq!(writes_to(&board, 0x1128), [0xc000_0000, 0xc001_0007]);
        let rate = board.log.iter().position(|&(op, reg, _)| op == 'w' && reg == 0x10d0).unwrap();
        let expected: Vec<_> = (0..16)
            .flat_map(|i| {
                let slot = [3, 7, 11, 15, 2, 6, 10, 14, 1, 5, 9, 13, 0, 4, 8, 12][i];
                let code = u32::from(table.high_impedance(vertical.scale_nv)[[0, 2, 1, 3][i / 4]].gain);
                [(0x155c, 0x1568, code), (0x1560, 0x156c, code + 16), (0x1564, 0x1570, code + 32)].into_iter().flat_map(
                    move |(data, select, code)| [('w', data, code), ('w', select, 1 << slot), ('w', select, 0)],
                )
            })
            .collect();
        let ports = |log: &[(char, u32, u32)]| {
            log.iter().copied().filter(|&(_, addr, _)| (0x155c..=0x1570).contains(&addr)).collect::<Vec<_>>()
        };
        assert_eq!(ports(&board.log[..rate]), expected, "preliminary upload");
        assert_eq!(ports(&board.log[rate..]), expected, "final upload");
        for (start, pos) in
            board.log.iter().enumerate().filter(|(_, op)| op.0 == 'w' && op.1 == 0x1574 && op.2 & 0x100 != 0)
        {
            let base = pos.2 & !0x100;
            assert_eq!(
                board.log[start..start + 6],
                [
                    ('w', 0x1574, base | 0x100),
                    ('w', 0x1574, base),
                    ('s', 20_000, 0),
                    ('w', 0x1574, base | 0x10),
                    ('w', 0x1574, (base | 0x10) & !1),
                    ('s', 20_000, 0),
                ],
            );
            assert_eq!(board.log[start + 6..start + 150], expected);
        }
        board.log.clear();
        let wave = (wpu(1.0), Band::Limit20);
        // without the checked table the 1 GSa/s setting takes 500 MSa/s: no upload, the high-rate control off
        let fallback = scope.horizontal_for_mode(&mut board, (&high, Processing::Normal), wave, None, Sweep::Normal);
        assert_eq!(fallback.map(|v| (v.h, v.rate)), Ok((high, RATE_MAX)));
        assert!(ports(&board.log).is_empty(), "no table uploaded without the checked table");
        board.log.clear();
        scope.horizontal_for_mode(&mut board, (&low, Processing::Normal), wave, None, Sweep::Normal).unwrap();
        assert_eq!(writes_to(&board, 0x1574), [0x11]);
        assert!(ports(&board.log).is_empty());
        board.log.clear();
        scope
            .horizontal_with_stray(
                &mut board,
                (&high, Processing::Normal),
                wave,
                None,
                Sweep::Normal,
                Some((&table, vertical)),
            )
            .unwrap();
        assert_eq!(writes_to(&board, 0x1574), [0x111, 0x11, 0x11, 0x10]);
        assert_eq!(ports(&board.log), expected, "cached ADC mode: final upload only");
    }
}
