// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The kernel's restart call (`reboot(2)`): a kexec start, and a restart into a boot mode of the board
//! (docs/update.md, "Restart into the mask ROM").
//!
//! The kernel's reboot-mode driver writes the number of a mode its device tree names (`mode-<name>`) into the
//! register the boot chain reads after the reset, when user space restarts with that name
//! (`LINUX_REBOOT_CMD_RESTART2`). A name it does not know is no error: the restart goes on as an ordinary one. So a
//! mode is asked for only when the running kernel lists it, in `MODES/<driver>/reboot_modes`; a kernel without that
//! list (older than the one that added it) offers no mode here.

use std::path::Path;

/// Where the kernel lists the modes of each reboot-mode driver, one directory a driver.
pub const MODES: &str = "/sys/class/reboot-mode";
/// The boot ROM's USB download: an RK3399 that restarts so waits for a host to send it a boot stage.
pub const MASKROM: &str = "maskrom";

/// The modes the running kernel lists under `dir`: the words of every `<driver>/reboot_modes`, the drivers by name.
pub fn modes(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut drivers: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    drivers.sort();
    drivers
        .iter()
        .filter_map(|d| std::fs::read_to_string(d.join("reboot_modes")).ok())
        .flat_map(|t| t.split_whitespace().map(str::to_string).collect::<Vec<_>>())
        .collect()
}

/// Ok when the running kernel lists `mode` under `dir`; otherwise what a restart with it would do instead.
pub fn offered(dir: &Path, mode: &str) -> Result<(), String> {
    let all = modes(dir);
    if all.iter().any(|m| m == mode) {
        return Ok(());
    }
    let listed = if all.is_empty() { format!("none listed in {}", dir.display()) } else { all.join(" ") };
    Err(format!(
        "the running kernel has no reboot mode '{}' (its modes: {}): a restart would be an ordinary one",
        mode, listed
    ))
}

#[cfg(target_os = "linux")]
mod sys {
    /// `sync(2)`, before a restart: the kernel does not sync on its own. Apart from `reboot`, so that the kexec start
    /// can ping the watchdog between the two (`kexec::jump`).
    pub fn sync() {
        unsafe { libc::sync() };
    }

    /// `reboot(2)` with `cmd` and, for `LINUX_REBOOT_CMD_RESTART2`, its argument. Returns only on failure, with what
    /// the call returned. Nothing is synced or unmounted here (the caller has done that: `sync`).
    pub fn reboot(cmd: libc::c_int, arg: Option<&std::ffi::CStr>) -> String {
        let a = arg.map_or(std::ptr::null(), |a| a.as_ptr());
        let r =
            unsafe { libc::syscall(libc::SYS_reboot, libc::LINUX_REBOOT_MAGIC1, libc::LINUX_REBOOT_MAGIC2, cmd, a) };
        format!("returned {}: {}", r, std::io::Error::last_os_error())
    }

    /// Everything synced, then the restart into `mode`, after `super::offered` said the kernel knows it. Returns only
    /// on failure.
    pub fn to_mode(mode: &str) -> String {
        match std::ffi::CString::new(mode) {
            Ok(m) => {
                sync();
                format!("reboot(RESTART2, {}) {}", mode, reboot(libc::LINUX_REBOOT_CMD_RESTART2, Some(&m)))
            }
            Err(_) => format!("mode '{}' with a NUL", mode.escape_debug()),
        }
    }
}

#[cfg(target_os = "linux")]
pub use sys::to_mode;
#[cfg(target_os = "linux")]
pub(crate) use sys::{reboot, sync};

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory like `MODES`: one driver directory with its `reboot_modes` for each (driver, text).
    fn class(name: &str, drivers: &[(&str, &str)]) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("oos-reboot-mode-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (driver, text) in drivers {
            std::fs::create_dir_all(d.join(driver)).unwrap();
            std::fs::write(d.join(driver).join("reboot_modes"), text).unwrap();
        }
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_listed_mode_is_offered() {
        let d = class("listed", &[("syscon-reboot-mode", "normal loader maskrom\n")]);
        assert_eq!(modes(&d), ["normal", "loader", "maskrom"]);
        assert_eq!(offered(&d, MASKROM), Ok(()));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Break it catches: a restart with a name the kernel does not know, which it takes as an ordinary restart.
    #[test]
    fn a_mode_the_kernel_does_not_list_is_refused() {
        let d = class("unlisted", &[("syscon-reboot-mode", "normal loader\n"), ("nvmem-reboot-mode", "maskromx\n")]);
        let e = offered(&d, MASKROM).unwrap_err();
        assert!(e.contains("(its modes: maskromx normal loader)") && e.contains("ordinary"), "{}", e);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_kernel_without_the_list_offers_no_mode() {
        let d = class("none", &[]);
        assert!(modes(&d).is_empty());
        assert!(offered(&d, MASKROM).unwrap_err().contains("none listed"));
        assert!(offered(&d.join("missing"), MASKROM).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn modes_of_several_drivers_are_read_in_name_order() {
        let d = class("several", &[("b-reboot-mode", "maskrom\n"), ("a-reboot-mode", "recovery fastboot\n")]);
        assert_eq!(modes(&d), ["recovery", "fastboot", "maskrom"]);
        assert_eq!(offered(&d, MASKROM), Ok(()));
        std::fs::remove_dir_all(d).unwrap();
    }
}
