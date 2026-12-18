// SPDX-License-Identifier: GPL-2.0-or-later

//! Layout and size of one batch of codes at 1 and 4 channels: the record stride in the C2H stream, its alignment,
//! the bytes moved per record, and that the decoded batch is a view of the receive buffer, not a copy.

// the DHO800/DHO900's rates and record sizes
#![cfg(oos_board = "dho")]

use std::io;

use oos_hal::dho::boot::sim::SimClock;
use oos_hal::dho::bus::{Bus, DmaBuf};
use oos_hal::dho::scu;
use oos_hal::dho::seq::{acquire_batch_on, frame_bytes, frame_stride, frames, read_len, window, Settings, State};

/// Every record of a play-out starts on this boundary of the stream (`frame_stride`).
const STREAM_ALIGN: usize = 8;
/// The receive buffer starts on a page (`DmaBuf`).
const PAGE: usize = 4096;

/// A bus whose ring holds `last + 1` records at once.
struct ReadyBus {
    last: u32,
}

impl Bus for ReadyBus {
    fn wr(&mut self, _: u32, _: u32) {}

    fn rd(&mut self, off: u32) -> u32 {
        match off {
            0x4080 => scu::PLAYINFO_DONE,
            0x4034 => scu::status::STOPPED,
            0x4010 | 0x4014 => self.last,
            _ => 0,
        }
    }
}

/// A C2H stream that writes the byte offset in the stream (mod 251) and remembers where it wrote.
#[derive(Default)]
struct Stream {
    pos: usize,
    targets: Vec<(usize, usize)>,
}

impl io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.targets.push((buf.as_ptr() as usize, buf.len()));
        for b in buf.iter_mut() {
            *b = (self.pos % 251) as u8;
            self.pos += 1;
        }
        Ok(buf.len())
    }
}

struct Case {
    mask: u32,
    channels: usize,
    tdiv: f64,
    records: u32,
    /// bytes of one record (all channels) and its stride in the stream
    record: usize,
    stride: usize,
}

const CASES: [Case; 4] = [
    // 1250 points: 2500 bytes, padded by 4 to the next multiple of 8
    Case { mask: 0b0001, channels: 1, tdiv: 100e-9, records: 5, record: 2500, stride: 2504 },
    // 314 points of 4 channels: 2512 bytes, no padding
    Case { mask: 0b1111, channels: 4, tdiv: 100e-9, records: 5, record: 2512, stride: 2512 },
    Case { mask: 0b0001, channels: 1, tdiv: 1e-6, records: 3, record: 25_000, stride: 25_000 },
    Case { mask: 0b1111, channels: 4, tdiv: 1e-6, records: 3, record: 25_000, stride: 25_000 },
];

#[test]
fn record_stride_alignment_and_bytes_per_record() {
    for c in &CASES {
        let s = Settings { mask: c.mask, tdiv: c.tdiv, frames: c.records, window: None, ..Settings::default() };
        let mut st = State::handover(c.mask, None);
        let p = st.configure(&s, None, None).unwrap().1;
        let case = format!("mask {:#06b}, {} s/div", c.mask, c.tdiv);

        // codes of the channels interleaved, 2 bytes each, no header
        assert_eq!(p.ratio as usize, c.channels, "{case}");
        let points = window(&s, &p).0 as usize;
        let record = frame_bytes(&s, &p);
        assert_eq!(record, 2 * c.channels * points, "{case}");
        assert_eq!(record, c.record, "{case}");

        let stride = frame_stride(record);
        assert_eq!(stride, c.stride, "{case}");
        assert_eq!(stride % STREAM_ALIGN, 0, "{case}");
        assert!(stride >= record && stride - record < STREAM_ALIGN, "{case}");

        let n = frames(&s, &p) as usize;
        assert_eq!(n, c.records as usize, "{case}");
        assert_eq!(read_len(n, record), n * stride, "{case}");
    }
}

#[test]
fn batch_is_a_view_of_the_receive_buffer() {
    for c in &CASES {
        let s = Settings { mask: c.mask, tdiv: c.tdiv, frames: c.records, window: None, ..Settings::default() };
        let mut st = State::handover(c.mask, None);
        let p = st.configure(&s, None, None).unwrap().1;
        let case = format!("mask {:#06b}, {} s/div", c.mask, c.tdiv);
        let record = frame_bytes(&s, &p);
        let stride = frame_stride(record);

        let mut bar = ReadyBus { last: c.records - 1 };
        let mut stream = Stream::default();
        let mut dma = DmaBuf::new();
        let count = acquire_batch_on(
            &mut st,
            &s,
            &p,
            &mut bar,
            &mut stream,
            &mut dma,
            &mut SimClock::default(),
            false,
            0,
            |_| {},
            || false,
            || false,
        )
        .unwrap();
        assert_eq!(count, c.records, "{case}");
        let n = count as usize;

        // one read of the whole batch, straight into the page-aligned receive buffer
        let &[(target, len)] = stream.targets.as_slice() else { panic!("{case}: reads {:?}", stream.targets) };
        assert_eq!(len, n * stride, "{case}");
        assert_eq!(target % PAGE, 0, "{case}");

        // the batch starts where the stream was written and stays inside it: the padding is dropped in place
        let data = dma.data();
        assert_eq!(data.as_ptr() as usize, target, "{case}");
        assert_eq!(data.len(), n * record, "{case}");
        for (k, rec) in data.chunks_exact(record).enumerate() {
            let at = k * stride;
            assert_eq!(rec[0], (at % 251) as u8, "{case}: record {k}");
            assert_eq!(rec[record - 1], ((at + record - 1) % 251) as u8, "{case}: record {k}");
        }
    }
}
