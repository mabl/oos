// SPDX-License-Identifier: GPL-2.0-or-later

//! Register and host-read budget for the stock raw batch path.

// the DHO800/DHO900's rates and record sizes
#![cfg(oos_board = "dho")]

use std::{cell::Cell, io};

use oos_hal::dho::boot::Clock;
use oos_hal::dho::bus::{Bus, DmaBuf};
use oos_hal::dho::scu;
use oos_hal::dho::seq::{acquire_batch_on, prearm, Settings, State};

struct VirtualClock<'a>(&'a Cell<u64>);

impl Clock for VirtualClock<'_> {
    fn sleep_us(&mut self, us: u64) {
        self.0.set(self.0.get() + us);
    }

    fn now_us(&mut self) -> u64 {
        self.0.get()
    }
}

struct RecordingBus<'a> {
    time: &'a Cell<u64>,
    first_ring_read: Option<u64>,
    fill_us: u64,
    last: u32,
    reads: Vec<u32>,
    writes: usize,
}

impl Bus for RecordingBus<'_> {
    fn wr(&mut self, _: u32, _: u32) {
        self.writes += 1;
    }

    fn rd(&mut self, off: u32) -> u32 {
        self.reads.push(off);
        match off {
            0x4080 => scu::PLAYINFO_DONE,
            0x4034 => scu::status::STOPPED,
            0x4010 => {
                let now = self.time.get();
                let first = *self.first_ring_read.get_or_insert(now);
                if now - first >= self.fill_us {
                    self.last
                } else {
                    0
                }
            }
            0x4014 => self.last,
            _ => 0,
        }
    }
}

#[derive(Default)]
struct RecordingDma(Vec<usize>);

impl io::Read for RecordingDma {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.push(buf.len());
        buf.fill(0);
        Ok(buf.len())
    }
}

#[test]
fn stock_batch_link_budget() {
    // At 100 ns/div each 2,500-byte record needs four bytes of wire padding.
    // The largest batch at 1 us/div crosses the 4 MiB DMA read limit.
    for armed in [false, true] {
        for (tdiv, payload, stride) in [(100e-9, 2_500, 2_504), (1e-6, 25_000, 25_000)] {
            for records in [1, 3, 200] {
                check_batch(tdiv, payload, stride, records, armed, (0, 0, 0));
            }
            // One ring read per 200 us sleep or per idle callback within the fill wait.
            // Without idle work, the live 25 ms wait permits 125 additional reads.
            // With work, the number is bounded by callback count, not the record count.
            for fill in [(25, 400, 0), (25, 25_200, 0), (25, 25_200, 1_000)] {
                check_batch(tdiv, payload, stride, 200, armed, fill);
            }
        }
    }
}

fn check_batch(tdiv: f64, payload: usize, stride: usize, records: u32, armed: bool, fill: (u64, u64, u64)) {
    let (wait_ms, fill_us, idle_us) = fill;
    let interval = if idle_us == 0 { 200 } else { idle_us };
    let fill_polls = fill_us.min(wait_ms * 1000).div_ceil(interval) as usize;
    let settings = Settings { tdiv, frames: records, window: None, ..Settings::default() };
    let mut state = State::handover(1, None);
    let params = state.configure(&settings, None, None).unwrap().1;
    let time = Cell::new(0);
    let mut bar =
        RecordingBus { time: &time, first_ring_read: None, fill_us, last: records - 1, reads: vec![], writes: 0 };
    let mut stream = RecordingDma::default();
    let mut dma = DmaBuf::new();
    let mut clock = VirtualClock(&time);
    if armed {
        prearm(&mut state, &settings, &params, &mut bar, &mut stream, &mut clock, |_| {}).unwrap();
    }
    let calls = Cell::new(0);
    let count = acquire_batch_on(
        &mut state,
        &settings,
        &params,
        &mut bar,
        &mut stream,
        &mut dma,
        &mut clock,
        armed,
        wait_ms,
        |_| {},
        || false,
        || {
            calls.set(calls.get() + 1);
            time.set(time.get() + idle_us);
            idle_us != 0
        },
    );
    let case = format!("{records} records, prearmed={armed}, {tdiv} s/div, fill={fill:?}");
    let captured = if fill_us > wait_ms * 1000 { 1 } else { records };
    assert_eq!(count, Ok(captured), "{case}");
    assert_eq!(calls.get(), fill_polls, "{case}");

    // One arm and one play. Only the ring-fill polls vary here. The first-trigger poll is immediately ready.
    assert_eq!(bar.writes, 75, "{case}");
    let mut reads = vec![0x4080, 0x4034, 0x4010, 0x4014, 0x4010];
    reads.extend(vec![0x4010; fill_polls]);
    reads.extend([0x4034, 0x4080]);
    assert_eq!(bar.reads, reads, "{case}");

    let bytes = captured as usize * stride;
    let expected_reads =
        if bytes > 4 * 1024 * 1024 { vec![4 * 1024 * 1024, bytes - 4 * 1024 * 1024] } else { vec![bytes] };
    assert_eq!(stream.0, expected_reads, "{case}");
    assert_eq!(dma.data().len(), captured as usize * payload, "{case}");
}
