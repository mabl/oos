// SPDX-License-Identifier: GPL-2.0-or-later

//! Host-only relay-off sequence (docs/protocols/mho-acquisition.md section 9.5).
//! There is no controller transport or evidence of contact state.

use std::io;
use std::time::Duration;

const OFF: [&[u8; 25]; 2] = [b":AFG:RELay:CH1:STATe 0,0\n", b":AFG:RELay:CH2:STATe 0,0\n"];

trait Link {
    /// Keep exclusive silence for at least this long, or fail.
    fn quiet(&mut self, duration: Duration) -> io::Result<()>;
    /// One contiguous burst. Return the number sent when transmission finishes.
    fn burst(&mut self, line: &[u8; 25]) -> io::Result<usize>;
}

/// Completion accounts only for the bursts. Never follow a short burst with a suffix or a flush line.
fn request_off(link: &mut impl Link) -> io::Result<()> {
    link.quiet(Duration::from_secs(12))?;
    for i in 0..16 {
        if i != 0 {
            // Count from completion so a delayed burst cannot shorten the next interval.
            link.quiet(Duration::from_millis(200))?;
        }
        let line = OFF[i % 2];
        if link.burst(line)? != line.len() {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "incomplete generator relay line"));
        }
    }
    Ok(())
}

mod tests;
