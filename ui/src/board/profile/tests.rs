// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;
#[cfg(oos_board = "dho")]
use crate::board::dho::profile::PROFILE;

/// A sysfs tree under a fresh folder: per core (capacity, L1d, L2, line), as the RK3399's kernel writes them.
fn fake(cores: &[(Option<u32>, &str, &str, &str)]) -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("oos-profile-{}-{}", std::process::id(), n));
    let _ = std::fs::remove_dir_all(&root);
    for (i, (cap, l1d, l2, line)) in cores.iter().enumerate() {
        let d = root.join(format!("cpu{}", i));
        let idx = |k: usize, level: &str, kind: &str, size: &str| {
            let c = d.join("cache").join(format!("index{}", k));
            std::fs::create_dir_all(&c).unwrap();
            for (f, v) in [("level", level), ("type", kind), ("size", size), ("coherency_line_size", line)] {
                if !v.is_empty() {
                    std::fs::write(c.join(f), format!("{}\n", v)).unwrap();
                }
            }
        };
        idx(0, "1", "Data", l1d);
        idx(1, "1", "Instruction", "32K");
        idx(2, "2", "Unified", l2);
        if let Some(cap) = cap {
            std::fs::write(d.join("cpu_capacity"), format!("{}\n", cap)).unwrap();
        }
    }
    // files beside the cores that are not cores
    std::fs::create_dir_all(root.join("cpufreq")).unwrap();
    std::fs::write(root.join("online"), "0-5\n").unwrap();
    root
}

fn rk3399() -> Vec<(Option<u32>, &'static str, &'static str, &'static str)> {
    let mut c = vec![(Some(485), "32K", "512K", "64"); 4];
    c.extend([(Some(1024), "32K", "1024K", "64"); 2]);
    c
}

#[cfg(oos_board = "dho")]
#[test]
fn the_rk3399_kernel_agrees_with_the_documented_profile() {
    let seen = read(&fake(&rk3399()));
    assert_eq!(seen.len(), 6);
    assert_eq!(seen[5], Seen { capacity: 1024, l1d: Some(32 << 10), l2: Some(1 << 20), line: Some(64) });
    assert_eq!(PROFILE.check(&seen), Agreement::Agrees { complete: true });
}

#[cfg(oos_board = "dho")]
#[test]
fn the_unit_kernel_reports_the_cores_without_cache_sizes() {
    // what the DHO924S's kernel reports (unit, 2026-12-01): capacities 381 and 1024, caches named without sizes
    let mut c = vec![(Some(381), "", "", ""); 4];
    c.extend([(Some(1024), "", "", ""); 2]);
    assert_eq!(PROFILE.check(&read(&fake(&c))), Agreement::Agrees { complete: false });
    // one big core missing differs even so
    c.pop();
    let want = Mismatch::Cores { capacity: 1024, seen: 1, profile: 2 };
    assert_eq!(PROFILE.check(&read(&fake(&c))), Agreement::Differs(want));
}

#[cfg(oos_board = "dho")]
#[test]
fn a_kernel_view_that_differs_or_lacks_a_value_does_not_agree() {
    // a little core with another L2
    let mut c = rk3399();
    c[1].2 = "256K";
    assert_eq!(PROFILE.check(&read(&fake(&c))), Agreement::Differs(Mismatch::Caches { capacity: 485 }));
    // all cores alike: one kind of core where the profile has two
    let c = vec![(None, "32K", "512K", "64"); 6];
    assert_eq!(PROFILE.check(&read(&fake(&c))), Agreement::Differs(Mismatch::Kinds { seen: 1, profile: 2 }));
    // another line size
    let mut c = rk3399();
    for x in &mut c {
        x.3 = "128";
    }
    assert_eq!(PROFILE.check(&read(&fake(&c))), Agreement::Differs(Mismatch::Line { seen: 128, profile: 64 }));
    // one size not reported: what is reported agrees; no sysfs at all: nothing read
    let mut c = rk3399();
    c[0].1 = "";
    assert_eq!(PROFILE.check(&read(&fake(&c))), Agreement::Agrees { complete: false });
    assert_eq!(PROFILE.check(&read(Path::new("/nonexistent/oos"))), Agreement::Unread);
}

#[cfg(oos_board = "dho")]
#[test]
fn workers_get_the_little_cluster_and_its_share() {
    assert_eq!(PROFILE.workers().cores, 4);
    // the plan page's figures: 32 KiB of L1d per record and channel, 512 KiB / 4 of L2 per worker
    assert_eq!(PROFILE.worker_budget(), (32 << 10, Some(128 << 10)));
    // a family without a profile: the plan's assumed L1d, and no L2 share while its cores are not known
    assert_eq!(SAFE.worker_budget(), (32 << 10, None));
    assert_eq!((SAFE.line, SAFE.vector, SAFE.clusters[0].l2), (64, 16, 256 << 10));
    // a family of one kind of core only: that cluster
    let big = Profile { clusters: &[Cluster { cores: 2, big: true, l1d: 64 << 10, l2: 2 << 20 }], ..SAFE };
    assert_eq!(big.worker_budget(), (64 << 10, Some(1 << 20)));
    // its unknown core count is no mismatch, its one kind of core is
    assert_eq!(SAFE.check(&read(&fake(&[(None, "32K", "256K", "64"); 3]))), Agreement::Agrees { complete: true });
    assert_eq!(SAFE.check(&read(&fake(&rk3399()))), Agreement::Differs(Mismatch::Kinds { seen: 2, profile: 1 }));
}

#[cfg(oos_board = "dho")]
#[test]
fn a_family_without_a_profile_knows_no_service_term() {
    assert_eq!(SAFE.service, Service::UNKNOWN);
    assert_eq!(SAFE.service.measured(), (0, 5));
    let some = Service { record: Some((900, 2_000)), ..Service::UNKNOWN };
    assert_eq!(some.measured(), (1, 5));
    // the DHO's terms are not measured yet
    assert_eq!(PROFILE.service.measured(), (0, 5));
}

#[test]
fn sizes_as_sysfs_writes_them() {
    assert_eq!(size("32K"), Some(32 << 10));
    assert_eq!(size("1M"), Some(1 << 20));
    assert_eq!(size("4096"), Some(4096));
    assert_eq!(size("x"), None);
}
