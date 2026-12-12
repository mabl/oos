// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The FPGA configuration gate before PCIe. The bitstream uses the Kintex-7 slave serial sequence (UG470).

use super::{b, level, spidevs};
use oos_hal::dho::gpio::{FallingEdges, Line};
use std::io::{self, Write};
use std::time::{Duration, Instant};

trait Config {
    fn reset(&mut self) -> Result<bool, String>;
    fn init_ready(&self) -> Result<bool, String>;
    fn done(&self) -> Result<bool, String>;
    fn done_after_stream(&self) -> Result<bool, String>;
    fn spi(&self) -> Result<impl Write, String>;
}

fn gpio(e: io::Error) -> String {
    e.to_string()
}

fn wait_high(get: impl Fn() -> io::Result<bool>) -> Result<bool, String> {
    let t = Instant::now();
    loop {
        if get().map_err(gpio)? {
            return Ok(true);
        }
        if t.elapsed() > Duration::from_secs(1) {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct ConfigPins {
    init: FallingEdges,
    done: Line,
    // Keep ownership through the stream and DONE wait, as on the original load path.
    program: Option<Line>,
}

fn release(observed: io::Result<bool>, released: io::Result<()>) -> Result<bool, String> {
    match (observed, released) {
        (Ok(low), Ok(())) => Ok(low),
        (Err(e), Ok(())) => Err(format!("INIT_B observation: {e}")),
        (Ok(_), Err(e)) => Err(format!("release PROGRAM_B: {e}")),
        (Err(e), Err(release)) => Err(format!("INIT_B observation: {e}; release PROGRAM_B: {release}")),
    }
}

impl Config for ConfigPins {
    fn reset(&mut self) -> Result<bool, String> {
        let (prog, (was_high, since)) = Line::output_after(b::line::PROGRAM_B, false, || {
            Ok((self.init.get()?, FallingEdges::timestamp()?))
        }).map_err(gpio)?;
        println!("bringup: PROGRAM_B requested low");
        std::thread::sleep(Duration::from_millis(1));
        // A userspace poll can miss a short low. The kernel queue is armed before PROGRAM_B, and timestamps exclude
        // older events. A sampled low also covers the case where INIT_B is already low at a cold power-up.
        let observed = self.init.get().and_then(|high| {
            if !was_high && !high { Ok(true) } else { self.init.since(since, Duration::from_millis(100)) }
        });
        if matches!(observed, Ok(true)) {
            println!("bringup: INIT_B low observed");
        }
        let released = prog.set(true);
        if released.is_ok() {
            println!("bringup: PROGRAM_B requested high");
        }
        self.program = Some(prog);
        release(observed, released)
    }

    fn init_ready(&self) -> Result<bool, String> {
        wait_high(|| self.init.get())
    }

    fn done(&self) -> Result<bool, String> {
        self.done.get().map_err(gpio)
    }

    fn done_after_stream(&self) -> Result<bool, String> {
        wait_high(|| self.done.get())
    }

    fn spi(&self) -> Result<impl Write, String> {
        std::fs::OpenOptions::new()
            .write(true)
            .open(b::FPGA_SPI)
            .map_err(|e| format!("{}: {} (spidevs here: {})", b::FPGA_SPI, e, spidevs()))
    }
}

fn load(io: &mut impl Config, data: &[u8]) -> Result<(), String> {
    if !io.reset()? {
        return Err("INIT_B did not go low on this PROGRAM_B request".into());
    }
    if !io.init_ready()? {
        return Err("INIT_B stayed low after PROGRAM_B: the FPGA is not ready for its image (supply?)".into());
    }
    if io.done()? {
        return Err("DONE already high before sending the new image".into());
    }
    println!("bringup: INIT_B high, DONE low before stream");
    let mut spi = io.spi()?;
    let t = Instant::now();
    for c in data.chunks(b::SPI_CHUNK) {
        spi.write_all(c).map_err(|e| format!("{}: {}", b::FPGA_SPI, e))?;
    }
    println!("bringup: image sent in {:.1} s", t.elapsed().as_secs_f32());
    spi.write_all(&[0xff; 64]).map_err(|e| format!("{}: FPGA startup clocks: {}", b::FPGA_SPI, e))?;
    if !io.done_after_stream()? {
        return Err("DONE stayed low after the image and startup clocks".into());
    }
    Ok(())
}

pub(in crate::mho) fn fpga(image: &str) -> Result<(), String> {
    let path = format!("{}/{}", b::FPGA_DIR, image);
    let file = std::fs::read(&path).map_err(|e| format!("{}: {}", path, e))?;
    let (part, data) = b::bit_payload(&file).map_err(|e| format!("{}: {}", path, e))?;
    println!("bringup: {} for part {:?}, {} bytes", path, part, data.len());
    // Never reconfigure behind a bound endpoint.
    crate::pcie::pcie_down().map_err(gpio)?;
    let init = FallingEdges::request(b::line::INIT_B).map_err(gpio)?;
    let done = Line::input(b::line::DONE).map_err(gpio)?;
    println!("bringup: before: INIT_B {} DONE {}", u8::from(init.get().map_err(gpio)?), level(&done));
    let mut port = ConfigPins { init, done, program: None };
    load(&mut port, data)?;
    println!("bringup: DONE high, waiting 5 s as the stock system does");
    std::thread::sleep(Duration::from_secs(5));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Mock {
        fail: &'static str,
        events: RefCell<Vec<&'static str>>,
    }

    impl Write for &Mock {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            let event = if data == [0xff; 64] { "clocks" } else { "stream" };
            self.events.borrow_mut().push(event);
            if self.fail == event { Err(io::Error::other("SPI transfer failed")) } else { Ok(data.len()) }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Config for Mock {
        fn reset(&mut self) -> Result<bool, String> {
            self.events.borrow_mut().push("INIT_B low");
            Ok(self.fail != "INIT_B low")
        }

        fn init_ready(&self) -> Result<bool, String> {
            self.events.borrow_mut().push("INIT_B high");
            Ok(self.fail != "INIT_B high")
        }

        fn done(&self) -> Result<bool, String> {
            self.events.borrow_mut().push("DONE low");
            Ok(self.fail == "DONE low")
        }

        fn done_after_stream(&self) -> Result<bool, String> {
            self.events.borrow_mut().push("DONE high");
            Ok(self.fail != "DONE high")
        }

        fn spi(&self) -> Result<impl Write, String> {
            Ok(self)
        }
    }

    #[test]
    fn only_a_fresh_load_passes_the_configuration_gate() {
        let order = ["INIT_B low", "INIT_B high", "DONE low", "stream", "clocks", "DONE high"];
        for (i, error) in [
            "did not go low",
            "stayed low after PROGRAM_B",
            "DONE already high",
            "SPI transfer failed",
            "FPGA startup clocks",
            "DONE stayed low",
        ]
        .into_iter()
        .enumerate()
        {
            let mut port = Mock { fail: order[i], events: RefCell::default() };
            let result = load(&mut port, &[0x21; 100]);
            assert!(result.unwrap_err().contains(error));
            assert_eq!(port.events.into_inner(), order[..=i]);
        }
        let mut port = Mock { fail: "", events: RefCell::default() };
        load(&mut port, &[0x21; 100]).unwrap();
        assert_eq!(port.events.into_inner(), order);
    }

    #[test]
    fn observation_and_release_errors_are_not_lost() {
        for message in ["level read failed", "event read failed"] {
            let failed = || Err(io::Error::other(message));
            assert!(release(failed(), Ok(())).unwrap_err().contains(message));
            let both = release(failed(), Err(io::Error::other("write failed"))).unwrap_err();
            assert!(both.contains(message) && both.contains("release PROGRAM_B: write failed"));
        }
    }
}
