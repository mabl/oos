// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the UI takes from the MHO900 without touching its acquisition board: the volts-per-division steps, the SoC's
//! temperatures, and the FPGA's thermal zone that an acquisition start checks.

use std::path::Path;

/// The fine volts-per-division steps in nV: 1-2-5 with fine steps in between, 1 mV/div to 10 V/div. The stock system
/// takes 500 uV/div as 1 mV/div: the same front-end words and lane gain on four units, and the MHO934's menu ends at
/// 1 mV/div (**verified on the unit**, `mho-check.py --afe`, GitHub issues #4 and #248). OOS does not drive the front
/// ends yet, so the steps only shape the demo.
pub fn scale_ladder() -> Vec<i64> {
    let mut v = Vec::with_capacity(701);
    for d in 0..5 {
        let b = 100_000 * 10i64.pow(d);
        v.extend((0..50).map(|k| b + k * b / 50));
        v.extend((0..60).map(|k| 2 * b + k * b / 20));
        v.extend((0..50).map(|k| 5 * b + k * b / 10));
    }
    v.push(10_000_000_000);
    v.retain(|&nv| nv >= 1_000_000);
    v
}

/// The SoC's thermal zones under `dir` (`/sys/class/thermal`): (type, degC), in the order of the zone numbers.
pub fn thermal_zones(dir: &Path) -> Vec<(String, f32)> {
    let mut v: Vec<(u32, String, f32)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n: u32 = e.file_name().to_str()?.strip_prefix("thermal_zone")?.parse().ok()?;
            let p = e.path();
            let name = std::fs::read_to_string(p.join("type")).ok()?.trim().to_string();
            let temp = std::fs::read_to_string(p.join("temp")).ok()?.trim().parse::<f32>().ok()? / 1000.0;
            Some((n, name, temp))
        })
        .collect();
    v.sort_by_key(|z| z.0);
    v.into_iter().map(|(_, n, t)| (n, t)).collect()
}

/// The FPGA's thermal zone: the kernel registers it while `xdma_chr` is bound (its sensor is the FPGA's XADC through
/// the register window), and the fan follows it with the CPU's and GPU's.
pub const FPGA_ZONE: &str = "fpga-thermal";

/// What the FPGA's zone under `dir` (`/sys/class/thermal`) shows: not there, there without a valid reading yet (the
/// driver answers no temperature until its first valid reading), or a reading in degC (whole millidegrees) with whether
/// the zone is enabled, its governor, its `hot` trip in degC when it has a valid one, and whether the fan (the
/// `pwm-fan` cooling device) is bound to it.
#[derive(Clone, Debug, PartialEq)]
pub enum FpgaZone {
    Absent,
    NoReading,
    Reading { celsius: f32, enabled: bool, policy: String, hot: Option<f32>, fan: bool },
}

/// The fan's cooling device type, which the FPGA's zone must be bound to.
pub const FAN_DEVICE: &str = "pwm-fan";
/// The governor that drives the fan from the zone's active trips.
pub const GOVERNOR: &str = "step_wise";

/// The CPU's thermal zone: in OOS's own kernel (not the FPGA zone's) the fan follows it, through its active trips with
/// the `step_wise` governor that `oos-board early` gives it (docs/mho.md, "Fan"); its limit is its `critical` trip.
pub const CPU_ZONE: &str = "cpu-thermal";

/// The FPGA's zone under `dir` (`FPGA_ZONE`, the first of that type).
pub fn fpga_zone(dir: &Path) -> FpgaZone {
    zone_of(dir, FPGA_ZONE, &["hot"])
}

/// The zone the fan follows and its name: the FPGA's where the kernel registers one, else the CPU's (`CPU_ZONE`, its
/// `hot` or else `critical` trip as the limit). OOS's kernel has no FPGA zone: there the fan follows the SoC, as in the
/// start from a snapshot. A kernel whose device tree describes an FPGA zone must not fall back if that zone fails
/// to register or disappears.
pub fn fan_zone(dir: &Path, require_fpga: bool) -> (&'static str, FpgaZone) {
    match fpga_zone(dir) {
        FpgaZone::Absent if !require_fpga => (CPU_ZONE, zone_of(dir, CPU_ZONE, &["hot", "critical"])),
        z => (FPGA_ZONE, z),
    }
}

/// Whether the running kernel describes an FPGA thermal zone, even before its sensor registers.
pub fn fpga_zone_described() -> bool {
    Path::new("/proc/device-tree/thermal-zones/fpga-thermal").exists()
}

/// The first zone of type `name` under `dir`, its limit the first trip of the first of `limits` types it has.
fn zone_of(dir: &Path, name: &str, limits: &[&str]) -> FpgaZone {
    let mut zones: Vec<(u32, std::path::PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n: u32 = e.file_name().to_str()?.strip_prefix("thermal_zone")?.parse().ok()?;
            let ty = std::fs::read_to_string(e.path().join("type")).ok()?;
            (ty.trim() == name).then(|| (n, e.path()))
        })
        .collect();
    zones.sort();
    let Some((_, z)) = zones.first() else { return FpgaZone::Absent };
    let read = |f: &str| std::fs::read_to_string(z.join(f)).ok().map(|t| t.trim().to_string());
    let milli = |f: &str| read(f).and_then(|t| t.parse::<i64>().ok()).map(|m| m as f32 / 1000.0);
    let Some(celsius) = milli("temp") else { return FpgaZone::NoReading };
    let hot = limits.iter().find_map(|kind| {
        (0..16).find_map(|k| {
            (read(&format!("trip_point_{}_type", k))? == *kind)
                .then(|| milli(&format!("trip_point_{}_temp", k)))
                .flatten()
        })
    });
    let fan = (0..64).any(|k| read(&format!("cdev{}/type", k)).as_deref() == Some(FAN_DEVICE));
    FpgaZone::Reading {
        celsius,
        enabled: read("mode").as_deref() == Some("enabled"),
        policy: read("policy").unwrap_or_default(),
        hot,
        fan,
    }
}

/// Whether an acquisition may start, or go on, with the FPGA's zone `z`: a reading, the zone enabled and governed by
/// `GOVERNOR`, the fan bound to it, a valid `hot` trip and the reading below it. Err says what is missing.
pub fn check_fpga_zone(z: &FpgaZone) -> Result<String, String> {
    check_zone(FPGA_ZONE, z)
}

/// `check_fpga_zone` for the zone `name` (`fan_zone`); for the CPU's the Ok text says that the fan follows the CPU.
pub fn check_zone(name: &str, z: &FpgaZone) -> Result<String, String> {
    match z {
        FpgaZone::Absent => Err(format!("no thermal zone {}: the fan would not follow it", name)),
        FpgaZone::NoReading => Err(format!("the zone {} has no valid reading", name)),
        FpgaZone::Reading { enabled: false, .. } => Err(format!("the zone {} is not enabled", name)),
        FpgaZone::Reading { policy, .. } if policy != GOVERNOR => {
            Err(format!("the zone {} is not governed by {} (its policy: {:?})", name, GOVERNOR, policy))
        }
        FpgaZone::Reading { fan: false, .. } => {
            Err(format!("the fan ({}) is not bound to the zone {}", FAN_DEVICE, name))
        }
        FpgaZone::Reading { hot: None, .. } => Err(format!("the zone {} has no valid hot trip", name)),
        FpgaZone::Reading { celsius, hot: Some(h), .. } if celsius >= h => {
            Err(format!("{} reads {:.1} degC, at or above the zone's hot trip of {:.1} degC", name, celsius, h))
        }
        FpgaZone::Reading { celsius, hot: Some(h), .. } if name == CPU_ZONE => Ok(format!(
            "no FPGA zone in this kernel: the fan follows the CPU's zone {} {:.1} degC, enabled, {}, the fan bound, \
             limit {:.1} degC (as in the start from a snapshot)",
            name, celsius, GOVERNOR, h
        )),
        FpgaZone::Reading { celsius, hot: Some(h), .. } => Ok(format!(
            "FPGA zone present: {} {:.1} degC, enabled, {}, the fan bound, hot trip {:.1} degC",
            name, celsius, GOVERNOR, h
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scales_run_from_a_millivolt_to_ten_volts() {
        let v = scale_ladder();
        assert_eq!(v.first(), Some(&1_000_000));
        assert_eq!(v.last(), Some(&10_000_000_000));
        assert!(v.windows(2).all(|w| w[0] < w[1]));
        assert!(v.contains(&2_000_000) && v.contains(&5_000_000));
    }

    // Break it catches: another zone taken for the FPGA's, a zone without a reading, disabled, under another governor,
    // without the fan or without a valid hot trip accepted, a start at or above the hot trip let through, a reading
    // that is not whole millidegrees taken.
    #[test]
    fn the_fpga_zone_is_found_and_checked() {
        let d = std::env::temp_dir().join(format!("oos-mho-fz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(fpga_zone(&d), FpgaZone::Absent);
        let put = |n: &str, f: &str, v: &str| {
            std::fs::create_dir_all(d.join(n)).unwrap();
            std::fs::write(d.join(n).join(f), v).unwrap();
        };
        put("thermal_zone0", "type", "cpu-thermal\n");
        put("thermal_zone0", "temp", "50000\n");
        assert_eq!(fpga_zone(&d), FpgaZone::Absent);
        put("thermal_zone3", "type", "fpga-thermal\n");
        assert_eq!(fpga_zone(&d), FpgaZone::NoReading, "no temp file: no valid reading yet");
        put("thermal_zone3", "temp", "nan\n");
        assert_eq!(fpga_zone(&d), FpgaZone::NoReading, "not whole millidegrees");
        put("thermal_zone3", "temp", "55250\n");
        put("thermal_zone3", "mode", "enabled\n");
        put("thermal_zone3", "policy", "step_wise\n");
        put("thermal_zone3", "trip_point_0_type", "active\n");
        put("thermal_zone3", "trip_point_0_temp", "64000\n");
        put("thermal_zone3", "trip_point_1_type", "hot\n");
        assert!(check_fpga_zone(&fpga_zone(&d)).unwrap_err().contains("fan"), "no fan bound");
        put("cooling_device0", "type", "pwm-fan\n");
        std::os::unix::fs::symlink(d.join("cooling_device0"), d.join("thermal_zone3/cdev0")).unwrap();
        assert!(
            check_fpga_zone(&fpga_zone(&d)).unwrap_err().contains("no valid hot trip"),
            "a hot trip without its temp"
        );
        put("thermal_zone3", "trip_point_1_temp", "75000\n");
        let z = fpga_zone(&d);
        let want =
            FpgaZone::Reading { celsius: 55.25, enabled: true, policy: "step_wise".into(), hot: Some(75.0), fan: true };
        assert_eq!(z, want);
        assert!(check_fpga_zone(&z).unwrap().contains("55.2 degC, enabled, step_wise, the fan bound, hot trip 75.0"));
        put("thermal_zone3", "temp", "75000\n");
        assert!(check_fpga_zone(&fpga_zone(&d)).unwrap_err().contains("hot trip of 75.0"));
        put("thermal_zone3", "temp", "55000\n");
        put("thermal_zone3", "policy", "user_space\n");
        assert!(check_fpga_zone(&fpga_zone(&d)).unwrap_err().contains("not governed by step_wise"));
        put("thermal_zone3", "mode", "disabled\n");
        assert!(check_fpga_zone(&fpga_zone(&d)).unwrap_err().contains("not enabled"));
        assert!(check_fpga_zone(&FpgaZone::Absent).unwrap_err().contains("would not follow"));
        assert!(check_fpga_zone(&FpgaZone::NoReading).unwrap_err().contains("no valid reading"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_thermal_zones_are_read_in_order() {
        let d = std::env::temp_dir().join(format!("oos-mho-tz-{}", std::process::id()));
        let zones = [
            ("thermal_zone10", "x", "1000"),
            ("thermal_zone1", "gpu-thermal", "46875"),
            ("thermal_zone0", "soc-thermal", "52222"),
        ];
        for (n, t, c) in zones {
            std::fs::create_dir_all(d.join(n)).unwrap();
            std::fs::write(d.join(n).join("type"), t).unwrap();
            std::fs::write(d.join(n).join("temp"), c).unwrap();
        }
        std::fs::create_dir_all(d.join("cooling_device0")).unwrap();
        let z = thermal_zones(&d);
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(z.iter().map(|z| z.0.as_str()).collect::<Vec<_>>(), ["soc-thermal", "gpu-thermal", "x"]);
        assert!((z[0].1 - 52.222).abs() < 1e-3);
    }

    // Break it catches: OOS's kernel (no FPGA zone) refused although the fan follows the CPU's zone (hernan2800's
    // MHO934, mho-dev-98, issue #248), the CPU's critical trip not taken as its limit, an FPGA zone passed over for the
    // CPU's where both are there.
    #[test]
    fn without_an_fpga_zone_the_fan_follows_the_cpu() {
        let d = std::env::temp_dir().join(format!("oos-mho-cz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let put = |n: &str, f: &str, v: &str| {
            std::fs::create_dir_all(d.join(n)).unwrap();
            std::fs::write(d.join(n).join(f), v).unwrap();
        };
        for (f, v) in [("type", "cpu-thermal\n"), ("temp", "45000\n"), ("mode", "enabled\n"), ("policy", "step_wise\n")]
        {
            put("thermal_zone0", f, v);
        }
        put("thermal_zone0", "trip_point_0_type", "active\n");
        put("thermal_zone0", "trip_point_0_temp", "38000\n");
        put("thermal_zone0", "trip_point_1_type", "critical\n");
        put("thermal_zone0", "trip_point_1_temp", "95000\n");
        put("thermal_zone0/cdev0", "type", "pwm-fan\n");
        let (name, z) = fan_zone(&d, false);
        assert_eq!(name, CPU_ZONE);
        assert_eq!(fan_zone(&d, true), (FPGA_ZONE, FpgaZone::Absent));
        assert!(check_zone(FPGA_ZONE, &fan_zone(&d, true).1).is_err());
        assert!(check_zone(name, &z).unwrap().contains("the fan follows the CPU's zone"));
        assert!(matches!(z, FpgaZone::Reading { hot: Some(h), .. } if h == 95.0), "{:?}", z);
        put("thermal_zone0", "temp", "96000\n");
        assert!(check_zone(CPU_ZONE, &fan_zone(&d, false).1).is_err(), "at the limit the start stops");
        put("thermal_zone4", "type", "fpga-thermal\n");
        assert_eq!(fan_zone(&d, false).0, FPGA_ZONE, "an FPGA zone where there is one");
        let _ = std::fs::remove_dir_all(&d);
    }
}
