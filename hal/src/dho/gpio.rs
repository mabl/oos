// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Linux GPIO character device (v1 ABI), lines found by their device-tree names (e.g. `spi_afe_sclk`). Only libc.

use std::ffi::CStr;
use std::io::Read;
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

#[repr(C)]
#[derive(Default)]
struct ChipInfo {
    name: [u8; 32],
    label: [u8; 32],
    lines: u32,
}

#[repr(C)]
#[derive(Default)]
struct LineInfo {
    line_offset: u32,
    flags: u32,
    name: [u8; 32],
    consumer: [u8; 32],
}

#[repr(C)]
struct HandleRequest {
    lineoffsets: [u32; 64],
    flags: u32,
    default_values: [u8; 64],
    consumer_label: [u8; 32],
    lines: u32,
    fd: i32,
}

#[repr(C)]
struct HandleData {
    values: [u8; 64],
}

#[repr(C)]
struct EventRequest {
    lineoffset: u32,
    handleflags: u32,
    eventflags: u32,
    consumer_label: [u8; 32],
    fd: i32,
}

const fn iowr(nr: u32, size: usize) -> libc::c_ulong {
    ((3u32 << 30) | ((size as u32) << 16) | (0xb4 << 8) | nr) as libc::c_ulong
}
const fn ior(nr: u32, size: usize) -> libc::c_ulong {
    ((2u32 << 30) | ((size as u32) << 16) | (0xb4 << 8) | nr) as libc::c_ulong
}
const GET_CHIPINFO: libc::c_ulong = ior(0x01, std::mem::size_of::<ChipInfo>());
const GET_LINEINFO: libc::c_ulong = iowr(0x02, std::mem::size_of::<LineInfo>());
const GET_LINEHANDLE: libc::c_ulong = iowr(0x03, std::mem::size_of::<HandleRequest>());
const GET_LINEEVENT: libc::c_ulong = iowr(0x04, std::mem::size_of::<EventRequest>());
const GET_VALUES: libc::c_ulong = iowr(0x08, std::mem::size_of::<HandleData>());
const SET_VALUES: libc::c_ulong = iowr(0x09, std::mem::size_of::<HandleData>());
const REQUEST_INPUT: u32 = 1 << 0;
const REQUEST_OUTPUT: u32 = 1 << 1;

/// One requested GPIO line.
pub struct Line {
    fd: OwnedFd,
}

/// One input with a kernel queue of falling edges.
pub struct FallingEdges(std::fs::File);

enum Request<'a> {
    Chip(&'a mut ChipInfo),
    Info(&'a mut LineInfo),
    Handle(&'a mut HandleRequest),
    Event(&'a mut EventRequest),
    Get(&'a mut HandleData),
    Set(&'a mut HandleData),
}

fn ioctl(fd: &impl AsRawFd, request: Request<'_>, what: &str) -> std::io::Result<()> {
    let (number, ptr): (_, *mut libc::c_void) = match request {
        Request::Chip(p) => (GET_CHIPINFO, std::ptr::from_mut(p).cast()),
        Request::Info(p) => (GET_LINEINFO, std::ptr::from_mut(p).cast()),
        Request::Handle(p) => (GET_LINEHANDLE, std::ptr::from_mut(p).cast()),
        Request::Event(p) => (GET_LINEEVENT, std::ptr::from_mut(p).cast()),
        Request::Get(p) => (GET_VALUES, std::ptr::from_mut(p).cast()),
        Request::Set(p) => (SET_VALUES, std::ptr::from_mut(p).cast()),
    };
    // SAFETY: the live fd and the writable buffer matching each ioctl remain valid during the call.
    if unsafe { libc::ioctl(fd.as_raw_fd(), number as _, ptr) } < 0 {
        Err(err(what))
    } else {
        Ok(())
    }
}

fn handle(fd: i32) -> OwnedFd {
    // SAFETY: after a successful line request ioctl, the returned descriptor is new and owned by this process.
    unsafe { OwnedFd::from_raw_fd(fd) }
}

fn cstr(b: &[u8]) -> &str {
    CStr::from_bytes_until_nul(b).ok().and_then(|c| c.to_str().ok()).unwrap_or("")
}

fn err(what: &str) -> std::io::Error {
    let e = std::io::Error::last_os_error();
    std::io::Error::new(e.kind(), format!("{}: {}", what, e))
}

/// Legacy bit-bang traits cannot return IO errors. Log the failure and retain their default read value.
/// Fallible ports must propagate the result instead.
pub(super) fn best_effort<T: Default>(result: std::io::Result<T>) -> T {
    result.unwrap_or_else(|e| {
        eprintln!("oos gpio: {}", e);
        T::default()
    })
}

/// Finds line `name` on /dev/gpiochip0..9: (chip fd, offset).
fn find(name: &str) -> std::io::Result<(OwnedFd, u32)> {
    for c in 0..10 {
        // O_RDWR, and O_CLOEXEC as std opens every file: the chip is open only for this search
        let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(format!("/dev/gpiochip{}", c)) else {
            continue;
        };
        let fd = OwnedFd::from(f);
        let mut ci = ChipInfo::default();
        if ioctl(&fd, Request::Chip(&mut ci), "GPIO chip info").is_err() {
            continue;
        }
        for l in 0..ci.lines {
            let mut li = LineInfo { line_offset: l, ..Default::default() };
            if ioctl(&fd, Request::Info(&mut li), "GPIO line info").is_ok() && cstr(&li.name) == name {
                return Ok((fd, l));
            }
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("GPIO line '{}' not found", name)))
}

impl Line {
    fn request<T>(
        name: &str,
        flags: u32,
        value: u8,
        before: impl FnOnce() -> std::io::Result<T>,
    ) -> std::io::Result<(Line, T)> {
        let (chip, off) = find(name)?;
        let mut rq = HandleRequest {
            lineoffsets: [0; 64],
            flags,
            default_values: [0; 64],
            consumer_label: [0; 32],
            lines: 1,
            fd: 0,
        };
        rq.lineoffsets[0] = off;
        rq.default_values[0] = value;
        rq.consumer_label[..6].copy_from_slice(b"oos-hw");
        let before = before()?;
        ioctl(&chip, Request::Handle(&mut rq), name)?;
        Ok((Line { fd: handle(rq.fd) }, before))
    }
    /// Output line with initial value `value`.
    pub fn output(name: &str, value: bool) -> std::io::Result<Line> {
        Line::request(name, REQUEST_OUTPUT, value as u8, || Ok(())).map(|(line, ())| line)
    }

    /// Drive `value` after sampling another input, without putting GPIO lookup between the sample and the request.
    pub fn output_after<T>(
        name: &str,
        value: bool,
        sample: impl FnOnce() -> std::io::Result<T>,
    ) -> std::io::Result<(Line, T)> {
        Line::request(name, REQUEST_OUTPUT, value as u8, sample)
    }
    pub fn input(name: &str) -> std::io::Result<Line> {
        Line::request(name, REQUEST_INPUT, 0, || Ok(())).map(|(line, ())| line)
    }
    /// Drive the line, reporting a failed kernel operation to the caller.
    pub fn set(&self, v: bool) -> std::io::Result<()> {
        let mut d = HandleData { values: [0; 64] };
        d.values[0] = v as u8;
        ioctl(&self.fd, Request::Set(&mut d), "GPIO write")
    }
    /// Read the line; a failed kernel operation is not a low bit.
    pub fn get(&self) -> std::io::Result<bool> {
        input_value(&self.fd)
    }
}

fn input_value(fd: &impl AsRawFd) -> std::io::Result<bool> {
    let mut d = HandleData { values: [0; 64] };
    ioctl(fd, Request::Get(&mut d), "GPIO read")?;
    Ok(d.values[0] != 0)
}

impl FallingEdges {
    pub fn request(name: &str) -> std::io::Result<Self> {
        let (chip, lineoffset) = find(name)?;
        let mut rq = EventRequest {
            lineoffset,
            handleflags: REQUEST_INPUT,
            eventflags: 2, // GPIOEVENT_REQUEST_FALLING_EDGE
            consumer_label: [0; 32],
            fd: 0,
        };
        rq.consumer_label[..6].copy_from_slice(b"oos-hw");
        ioctl(&chip, Request::Event(&mut rq), name)?;
        Ok(Self(handle(rq.fd).into()))
    }

    pub fn get(&self) -> std::io::Result<bool> {
        input_value(&self.0)
    }

    /// Kernel event timestamps on Linux 5.7 and later use CLOCK_MONOTONIC.
    pub fn timestamp() -> std::io::Result<u64> {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: time is writable and the kernel fills exactly one timespec.
        if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 {
            return Err(err("GPIO event clock"));
        }
        Ok(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64)
    }

    /// Wait for a falling edge from this attempt, without treating queued older edges as evidence.
    pub fn since(&mut self, since_ns: u64, timeout: Duration) -> std::io::Result<bool> {
        let start = Instant::now();
        while let Some(left) = timeout.checked_sub(start.elapsed()) {
            let mut fd = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let ms = left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
            // SAFETY: fd holds one writable pollfd and the owned file keeps its descriptor live.
            match unsafe { libc::poll(&mut fd, 1, ms) } {
                0 => return Ok(false),
                n if n < 0 => {
                    let e = std::io::Error::last_os_error();
                    if e.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(e);
                }
                _ if fd.revents != libc::POLLIN => return Err(std::io::Error::other("GPIO event poll failed")),
                _ => {}
            }
            let mut event = [0u8; 16]; // gpioevent_data: u64 timestamp, u32 id, with padding on 64-bit Linux
            let size = self.0.read(&mut event)?;
            if size < 12 || u32::from_ne_bytes([event[8], event[9], event[10], event[11]]) != 2 {
                return Err(std::io::Error::other("invalid GPIO falling-edge event"));
            }
            if u64::from_ne_bytes(std::array::from_fn(|i| event[i])) >= since_ns {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
#[cfg(oos_board = "dho")]
mod tests {
    #[test]
    fn ioctl_numbers_match_linux_headers() {
        // linux/gpio.h v1: GPIO_GET_CHIPINFO_IOCTL 0x8044b401, GPIO_GET_LINEINFO_IOCTL 0xc048b402,
        // GPIO_GET_LINEHANDLE_IOCTL 0xc16cb403, GPIOHANDLE_GET/SET_LINE_VALUES_IOCTL 0xc040b408 / 0xc040b409
        assert_eq!(super::GET_CHIPINFO as u32, 0x8044_b401);
        assert_eq!(super::GET_LINEINFO as u32, 0xc048_b402);
        assert_eq!(super::GET_LINEHANDLE as u32, 0xc16c_b403);
        assert_eq!(super::GET_LINEEVENT as u32, 0xc030_b404);
        assert_eq!(super::GET_VALUES as u32, 0xc040_b408);
        assert_eq!(super::SET_VALUES as u32, 0xc040_b409);
    }

    #[test]
    fn line_reads_and_writes_return_ioctl_errors() {
        let line = super::Line { fd: std::fs::File::open("/dev/null").unwrap().into() };
        assert!(line.get().is_err());
        assert!(line.set(true).is_err());
        assert!(line.set(false).is_err());
    }

    #[test]
    fn falling_edges_ignore_older_events_and_keep_short_pulses_queued() {
        use std::{io::Write, os::unix::net::UnixStream, time::Duration};
        for events in [vec![99], vec![99, 101]] {
            let (mut tx, rx) = UnixStream::pair().unwrap();
            let mut queue = super::FallingEdges(super::OwnedFd::from(rx).into());
            for ns in &events {
                let mut event = [0u8; 16];
                event[..8].copy_from_slice(&u64::to_ne_bytes(*ns));
                event[8..12].copy_from_slice(&2u32.to_ne_bytes());
                tx.write_all(&event).unwrap();
            }
            assert_eq!(queue.since(100, Duration::from_secs(1)).unwrap(), events.len() == 2);
        }
    }

    #[test]
    fn infallible_adapter_keeps_values_and_defaults_only_after_an_error() {
        assert!(super::best_effort(Ok(true)));
        assert!(!super::best_effort(Ok(false)));
        super::best_effort(Ok(()));
        assert!(!super::best_effort::<bool>(Err(std::io::ErrorKind::PermissionDenied.into())));
        super::best_effort::<()>(Err(std::io::ErrorKind::PermissionDenied.into()));
    }
}
