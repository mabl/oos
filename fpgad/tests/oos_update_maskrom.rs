// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! `oos-update maskrom`: refused unless the running kernel lists the reboot mode `maskrom` (a restart with a name it
//! does not know is an ordinary one); a dry run without `--execute`. `--modes DIR` stands for /sys/class/reboot-mode.

use std::path::PathBuf;
use std::process::{Command, Output};

struct Modes(PathBuf);

impl Modes {
    /// A directory like /sys/class/reboot-mode with one driver that lists `modes`.
    fn new(name: &str, modes: &str) -> Modes {
        let d = std::env::temp_dir().join(format!("oos-update-maskrom-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("syscon-reboot-mode")).unwrap();
        std::fs::write(d.join("syscon-reboot-mode/reboot_modes"), modes).unwrap();
        Modes(d)
    }
    fn run(&self) -> Output {
        Command::new(env!("CARGO_BIN_EXE_oos-update"))
            .args(["maskrom", "--modes", self.0.to_str().unwrap()])
            .output()
            .unwrap()
    }
}

impl Drop for Modes {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// Break it catches: a kernel without the mode would restart the scope as usual instead of into the mask ROM.
#[test]
fn a_kernel_without_the_mode_is_refused() {
    let m = Modes::new("without", "normal loader\n");
    let o = m.run();
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("no reboot mode 'maskrom'") && text(&o).contains("ordinary"), "{}", text(&o));
}

#[test]
fn a_kernel_with_the_mode_gets_a_dry_run() {
    let m = Modes::new("with", "normal loader maskrom\n");
    let o = m.run();
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("dry run"), "{}", text(&o));
}
