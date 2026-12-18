// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! PCIe host and XDMA for the MHO900's FPGA behind the RK3399's PCIe host (docs/mho.md).
//!
//! The modules are those of a mainline kernel, loaded by name with `modprobe`: the RK3399 host driver
//! `pcie_rockchip_host` and the XDMA character driver `xdma_chr` (Prandr's rework of Xilinx's dma_ip_drivers,
//! built with the endpoint's IDs and with polled completion, which was a load parameter of Xilinx's driver).

/// The PCIe host driver (drivers/pci/controller/pcie-rockchip-host.c).
#[cfg(any(target_os = "linux", test))]
const HOST_MODULE: &str = "pcie_rockchip_host";
/// The XDMA character driver that makes /dev/xdma0_*.
#[cfg(any(target_os = "linux", test))]
const XDMA_MODULE: &str = "xdma_chr";

/// Read the kernel's module list directly. A failed inspection cannot establish that the bus is down.
#[cfg(any(target_os = "linux", test))]
fn module_state(modules: std::io::Result<String>) -> std::io::Result<(bool, bool)> {
    let modules = modules?;
    let loaded = |name| modules.lines().any(|line| line.split_whitespace().next() == Some(name));
    Ok((loaded(XDMA_MODULE), loaded(HOST_MODULE)))
}

/// The xdma parameters of `xdma.params` in the system settings (`oos-conf`; None or empty: driver defaults). Only
/// `c2h_timeout_ms=<n>` and `h2c_timeout_ms=<n>` (1 to 600000, decimal without a leading zero: the kernel reads a
/// module's uint parameter with base 0, so `01000` would be octal), each at most once: the line goes to `modprobe`
/// through a shell. Polling is compiled into the driver.
#[cfg(any(target_os = "linux", test))]
fn xdma_params(v: Option<&str>) -> Result<String, String> {
    let words: Vec<&str> = v.unwrap_or_default().split_whitespace().collect();
    let mut seen = Vec::new();
    for w in &words {
        let (key, val) = w.split_once('=').unwrap_or((w, ""));
        let ok = matches!(key, "c2h_timeout_ms" | "h2c_timeout_ms")
            && !val.is_empty()
            && val.bytes().all(|b| b.is_ascii_digit())
            && !val.starts_with('0')
            && val.parse::<u32>().is_ok_and(|n| (1..=600_000).contains(&n));
        if !ok || seen.contains(&key) {
            return Err(format!(
                "xdma.params: {:?} is not allowed (c2h_timeout_ms=<n>, h2c_timeout_ms=<n>, 1 to 600000, each once)",
                w
            ));
        }
        seen.push(key);
    }
    Ok(words.join(" "))
}

/// An invalid line leaves both timeouts at the driver's defaults.
#[cfg(any(target_os = "linux", test))]
fn xdma_params_or_default(v: Option<&str>) -> String {
    xdma_params(v).unwrap_or_else(|e| {
        eprintln!("oos-fpgad: {}; using the driver's default timeouts", e);
        String::new()
    })
}

/// PCIe host + xdma bring-up with retries (the loop of oos-fpga-up, without the FPGA boot), then BAR1. The device and
/// the xdma nodes are polled every 20 ms instead of the fixed 2 s / 1 s sleeps of oos-fpga-up (`modprobe` returns once
/// the driver probed, so a link that is up shows at once).
#[cfg(target_os = "linux")]
pub(crate) fn pcie_up() -> std::io::Result<oos_hal::dho::bus::Bar1> {
    let sh = |c: &str| std::process::Command::new("sh").arg("-c").arg(c).status().map(|s| s.success()).unwrap_or(false);
    let poll = |cond: &dyn Fn() -> bool, ms: u64| {
        let t = std::time::Instant::now();
        while !cond() {
            if t.elapsed().as_millis() as u64 >= ms {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        true
    };
    let dev = || std::path::Path::new("/sys/bus/pci/devices/0000:01:00.0").exists();
    let (xdma, _) = module_state(std::fs::read_to_string("/proc/modules"))?;
    if !xdma {
        for _ in 0..6 {
            sh(&format!("modprobe {} 2>/dev/null", HOST_MODULE));
            if poll(&dev, 2000) {
                break;
            }
            sh(&format!("rmmod {} 2>/dev/null", HOST_MODULE));
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        if !dev() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "FPGA did not appear on PCIe"));
        }
        let conf = std::process::Command::new("/bin/oos-conf")
            .arg("xdma.params")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        let params = xdma_params_or_default(conf.as_deref());
        eprintln!("oos-fpgad: modprobe {} {}", XDMA_MODULE, params);
        if !sh(&format!("modprobe {} {}", XDMA_MODULE, params)) {
            return Err(std::io::Error::other(format!("modprobe {} failed", XDMA_MODULE)));
        }
        let nodes = || ["/dev/xdma0_bypass", "/dev/xdma0_c2h_0"].iter().all(|n| std::path::Path::new(n).exists());
        if !poll(&nodes, 3000) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "xdma loaded, but /dev/xdma0_* did not appear",
            ));
        }
    }
    oos_hal::dho::bus::Bar1::open()
}

/// Unloads xdma and the PCIe host driver, the step before the BOOT command is sent again (`io::power_on`): the FPGA
/// must not reconfigure behind a bound endpoint. An error, with what `rmmod` said, if either module is still loaded
/// afterwards.
#[cfg(target_os = "linux")]
pub(crate) fn pcie_down() -> std::io::Result<()> {
    let run = |c: &str| std::process::Command::new("sh").arg("-c").arg(c).output().ok();
    let said: Vec<String> = [format!("rmmod {} 2>&1", XDMA_MODULE), format!("rmmod {} 2>&1", HOST_MODULE)]
        .iter()
        .filter_map(|c| run(c))
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if module_state(std::fs::read_to_string("/proc/modules"))? != (false, false) {
        return Err(std::io::Error::other(format!(
            "xdma or the PCIe host driver is still loaded after rmmod ({})",
            said.join("; ")
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{module_state, xdma_params, xdma_params_or_default};

    // Break it catches: a failed lsmod piped into grep looked like both modules were absent before reconfiguration.
    #[test]
    fn a_failed_module_read_does_not_confirm_removal() {
        assert!(module_state(Err(std::io::ErrorKind::PermissionDenied.into())).is_err());
        let state = |s: &str| module_state(Ok(s.into())).unwrap();
        assert_eq!(state(""), (false, false));
        assert_eq!(state("xdma_chr_other 8192 0 - Live 0\n"), (false, false));
        assert_eq!(state("xdma_chr 8192 0 - Live 0\n"), (true, false));
        assert_eq!(state("other 4096 0 - Live 0\npcie_rockchip_host 8192 0 - Live 0\n"), (false, true));
    }

    // Break it catches: parameters for a different driver, duplicate timeouts or shell syntax on the module line.
    #[test]
    fn the_mho_accepts_only_the_character_drivers_timeout_parameters() {
        assert_eq!(xdma_params(None).unwrap(), "");
        assert_eq!(xdma_params(Some(" \n")).unwrap(), "");
        assert_eq!(xdma_params(Some("c2h_timeout_ms=3000")).unwrap(), "c2h_timeout_ms=3000");
        assert_eq!(
            xdma_params(Some("h2c_timeout_ms=1  c2h_timeout_ms=600000")).unwrap(),
            "h2c_timeout_ms=1 c2h_timeout_ms=600000"
        );
        for bad in [
            "poll_mode=1",
            "c2h_timeout=1",
            "c2h_timeout_ms=0",
            "c2h_timeout_ms=01000",
            "h2c_timeout_ms=600001",
            "h2c_timeout_ms=",
            "c2h_timeout_ms=1; reboot",
            "c2h_timeout_ms=1 c2h_timeout_ms=2",
            "c2h_timeout_ms=-1",
            "c2h_timeout_ms=$(id)",
        ] {
            assert!(xdma_params(Some(bad)).is_err(), "{bad}");
            assert_eq!(xdma_params_or_default(Some(bad)), "", "{bad}");
        }
    }
}
