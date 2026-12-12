// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The release statement of an update package (ADR 0106): whether a package is a release of dekajoule/oos, checked
//! on the scope without a network. The release job of `.github/workflows/image.yml` attests the image (ADR 0103) and
//! then adds three lines to the package header:
//!
//! ```text
//! release v0.3.0
//! attestation <64 hex digits: SHA-256 of the Sigstore bundle that attests the image>
//! rsig <16 hex digits: release key id> <128 hex digits: Ed25519 over `text`>
//! ```
//!
//! `rsig` is the last of the further header lines, so the package's own signature (`sig`, by any key of
//! keys/update.pub) covers the statement too. A build without this module keeps the lines and ignores them (`pkg`).

use super::ed25519;
use super::hash::{hex, unhex};
use super::pkg::{key_id, Manifest};

/// First line of what a release key signs, so a release signature is never a package signature.
pub const MAGIC: &str = "OOS-RELEASE 1";
/// The header lines of the statement, in this order, `rsig` last of the further lines.
pub const LINES: [&str; 3] = ["release", "attestation", "rsig"];

/// What a package says about where it comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Provenance {
    /// No release statement: a package signed for OOS, built by anyone who holds a trusted key.
    None,
    /// A statement signed by a release key this build does not list (a newer release key): not checked, so its tag
    /// is not repeated.
    UnknownKey { key: [u8; 8] },
    /// A release of dekajoule/oos: the statement checked against a release key of this build.
    Release { tag: String, attestation: [u8; 32], key: [u8; 8] },
}

impl Provenance {
    /// One line for the job log, the web page and the shell.
    pub fn line(&self) -> String {
        match self {
            Provenance::None => {
                "provenance: not a release of dekajoule/oos (no release signature); install it only if \
                                 you know who built it"
                    .into()
            }
            Provenance::UnknownKey { key } => format!(
                "provenance: NOT CHECKED: a release statement by release key {}, which this build does not know (its \
                 release is not shown)",
                hex(key)
            ),
            Provenance::Release { tag, attestation, key } => format!(
                "provenance: release {} of dekajoule/oos (release key {}, attestation {})",
                tag,
                hex(key),
                &hex(attestation)[..16]
            ),
        }
    }
}

/// What a release key signs: `MAGIC`, then the header from `target` to the line before `rsig` (or before `key` when
/// the statement is being signed).
pub fn text(m: &Manifest) -> String {
    let full = m.signed_text();
    let body = &full[full.find('\n').map_or(0, |i| i + 1)..];
    let end = body.find("\nrsig ").or_else(|| body.rfind("\nkey ")).map_or(body.len(), |i| i + 1);
    format!("{}\n{}", MAGIC, &body[..end])
}

/// The `rsig` value for `m`, whose further lines end with `release` and `attestation`.
pub fn sign(seed: &[u8; 32], m: &Manifest) -> String {
    let sig = ed25519::sign(seed, text(m).as_bytes());
    format!("{} {}", hex(&key_id(&ed25519::public_key(seed))), hex(&sig))
}

/// A release tag as `tools/release-verify.py` takes it: `vX.Y.Z`, then optionally `-` or `+` and letters, digits, `.`
/// and `-`. No length of its own: the header's limit (`pkg::MAX_HEADER`) bounds it.
pub fn tag_ok(tag: &str) -> bool {
    let Some(v) = tag.strip_prefix('v') else { return false };
    let (core, suffix) = match v.find(['-', '+']) {
        Some(i) => (&v[..i], Some(&v[i + 1..])),
        None => (v, None),
    };
    let digits = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    core.split('.').count() == 3
        && core.split('.').all(digits)
        && suffix
            .is_none_or(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
}

/// The provenance of a package whose header checked (`pkg::verify_header`). Err: the package claims to be a release
/// and the claim does not hold, which no setting lets through.
pub fn provenance(m: &Manifest, keys: &[[u8; 32]]) -> Result<Provenance, String> {
    let of = |k: &str| m.extra.iter().filter(|(x, _)| x == k).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
    let [r, a, s] = LINES.map(of);
    if r.is_empty() && a.is_empty() && s.is_empty() {
        return Ok(Provenance::None);
    }
    let bad = |why: &str| Err(format!("RELEASE STATEMENT INVALID ({}): the package is refused", why));
    if r.len() != 1 || a.len() != 1 || s.len() != 1 {
        return bad("release, attestation and rsig must each be there once");
    }
    let order: Vec<&str> = m.extra.iter().map(|(k, _)| k.as_str()).filter(|k| LINES.contains(k)).collect();
    if order != LINES || m.extra.last().map(|(k, _)| k.as_str()) != Some("rsig") {
        return bad("the lines are not in the order release, attestation, rsig, with rsig last");
    }
    let tag = r[0].to_string();
    if !tag_ok(&tag) {
        return bad("the release is not a tag vX.Y.Z");
    }
    let Some(attestation) = unhex(a[0]).and_then(|b| <[u8; 32]>::try_from(b).ok()) else {
        return bad("the attestation is not 32 hex bytes");
    };
    let parts = s[0].split_once(' ').and_then(|(k, g)| {
        let key: [u8; 8] = unhex(k)?.try_into().ok()?;
        let sig: [u8; 64] = unhex(g)?.try_into().ok()?;
        Some((key, sig))
    });
    let Some((key, sig)) = parts else {
        return bad("rsig is not a key id and a signature");
    };
    let Some(pk) = keys.iter().find(|pk| key_id(pk) == key) else {
        return Ok(Provenance::UnknownKey { key });
    };
    if !ed25519::verify(pk, text(m).as_bytes(), &sig) {
        return Err(format!(
            "RELEASE SIGNATURE INVALID: the package claims to be release {} but was changed or not signed by release \
             key {}: refused",
            tag,
            hex(&key)
        ));
    }
    Ok(Provenance::Release { tag, attestation, key })
}

/// Whether an install goes on: never with a false release statement, and with `releases_only` (the system.conf switch
/// `update::RELEASES_ONLY`) only with a checked release.
pub fn admit(m: &Manifest, keys: &[[u8; 32]], releases_only: bool) -> Result<Provenance, String> {
    let p = provenance(m, keys)?;
    if releases_only && !matches!(p, Provenance::Release { .. }) {
        return Err(format!(
            "{}. This scope installs only releases ({} = on in the system settings): refused",
            p.line(),
            super::RELEASES_ONLY
        ));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::card::Backend;
    use crate::update::pkg::{build_release, build_with, verify, Release};

    const SEED: [u8; 32] = [42; 32];
    const REL: [u8; 32] = [7; 32];
    const ATT: [u8; 32] = [0xab; 32];

    fn release_pkg(tag: &str) -> Vec<u8> {
        let r = Release { seed: REL, tag, attestation: ATT };
        build_release(&SEED, &r, "20261207-120000", "6.12.115+", b"image", &[("trial", "kexec")]).unwrap()
    }

    fn manifest(p: &[u8]) -> Manifest {
        verify(p, &[ed25519::public_key(&SEED)], Backend::StockRecovery).unwrap().0.manifest
    }

    /// The package's own signature again (the community key is public: anyone can do this after a change).
    fn resign(m: &Manifest) -> Manifest {
        manifest(&crate::update::pkg::sign_manifest(&SEED, m, b"image").unwrap())
    }

    #[test]
    fn a_release_checks_and_a_plain_package_is_none() {
        let rk = [ed25519::public_key(&REL)];
        let m = manifest(&release_pkg("v0.3.0"));
        let key = key_id(&rk[0]);
        assert_eq!(provenance(&m, &rk), Ok(Provenance::Release { tag: "v0.3.0".into(), attestation: ATT, key }));
        assert!(provenance(&m, &rk).unwrap().line().contains("release v0.3.0 of dekajoule/oos"));
        let target = crate::update::pkg::target(Backend::StockRecovery);
        assert!(text(&m).starts_with(&format!("OOS-RELEASE 1\ntarget {target}\n")));
        #[cfg(oos_board = "dho")]
        assert_eq!(target, "dho900-recovery");
        #[cfg(oos_board = "mho")]
        assert_eq!(target, "mho900-recovery");
        assert!(text(&m).ends_with(&format!("trial kexec\nrelease v0.3.0\nattestation {}\n", hex(&ATT))));
        let plain = manifest(&build_with(&SEED, "20261207-120000", "6.12.115+", b"image", &[]).unwrap());
        assert_eq!(provenance(&plain, &rk), Ok(Provenance::None));
        assert_eq!(admit(&plain, &rk, false), Ok(Provenance::None));
        assert!(admit(&plain, &rk, true).unwrap_err().contains("installs only releases"));
        assert!(admit(&m, &rk, true).is_ok());
    }

    /// A release for a card of our own: its statement signs its own target, and the stock loader's image refuses it.
    #[test]
    fn a_release_for_uboot_states_its_target() {
        let rk = [ed25519::public_key(&REL)];
        let r = Release { seed: REL, tag: "v0.3.0", attestation: ATT };
        let p = crate::update::pkg::build_release_for(&SEED, Backend::Uboot, &r, "20261207-120000", "k", b"image", &[])
            .unwrap();
        let m = verify(&p, &[ed25519::public_key(&SEED)], Backend::Uboot).unwrap().0.manifest;
        assert!(
            text(&m).starts_with(&format!("OOS-RELEASE 1\ntarget {}\n", crate::update::pkg::target(Backend::Uboot)))
        );
        assert!(matches!(provenance(&m, &rk), Ok(Provenance::Release { .. })));
        assert!(verify(&p, &[ed25519::public_key(&SEED)], Backend::StockRecovery).is_err());
    }

    #[test]
    fn the_state_keeps_only_a_checked_release() {
        let m = manifest(&release_pkg("v0.3.0"));
        let e = crate::update::Entry::checked(&m, &[ed25519::public_key(&REL)]);
        assert_eq!((e.release.as_deref(), e.len), (Some("v0.3.0"), 5));
        assert_eq!(crate::update::Entry::checked(&m, &[ed25519::public_key(&[9; 32])]).release, None);
        assert_eq!(crate::update::Entry::of(&m).release, None, "keys/release.pub does not hold the test key");
    }

    #[test]
    fn an_unknown_release_key_is_not_checked_and_not_a_release() {
        let m = manifest(&release_pkg("v0.3.0"));
        let other = [ed25519::public_key(&[9; 32])];
        let p = provenance(&m, &other).unwrap();
        assert!(matches!(p, Provenance::UnknownKey { .. }) && p.line().contains("NOT CHECKED"));
        assert!(admit(&m, &other, true).is_err());
        assert!(provenance(&m, &[]).is_ok_and(|p| matches!(p, Provenance::UnknownKey { .. })));
        assert!(!p.line().contains("v0.3.0"), "a tag nothing checked is not repeated: {}", p.line());
    }

    #[test]
    fn a_statement_signed_with_the_package_key_is_no_release() {
        // the community key's secret is public: a statement it signs is a statement by an unknown release key
        let r = Release { seed: SEED, tag: "v0.3.0", attestation: ATT };
        let p = build_release(&SEED, &r, "20261207-120000", "6.12.115+", b"image", &[]).unwrap();
        let rk = [ed25519::public_key(&REL)];
        let key = key_id(&ed25519::public_key(&SEED));
        assert_eq!(provenance(&manifest(&p), &rk), Ok(Provenance::UnknownKey { key }));
        // and the tree never lists a package key as a release key
        let package_keys = crate::update::trusted_keys();
        assert!(crate::update::release_keys().iter().all(|k| !package_keys.contains(k)));
        assert!(!crate::update::release_keys().is_empty());
    }

    #[test]
    fn a_changed_statement_or_header_is_refused_whatever_the_switch() {
        let rk = [ed25519::public_key(&REL)];
        let m = manifest(&release_pkg("v0.3.0"));
        // another tag, another attestation, another build: re-signed with the package key, not the release key
        for (k, v) in [("release", "v9.9.9"), ("attestation", &hex(&[1; 32])[..])] {
            let mut x = m.clone();
            x.extra.iter_mut().find(|(n, _)| n == k).unwrap().1 = v.into();
            let e = provenance(&resign(&x), &rk).unwrap_err();
            assert!(e.contains("RELEASE SIGNATURE INVALID"), "{k}: {e}");
            assert!(admit(&resign(&x), &rk, false).is_err());
        }
        let mut x = m.clone();
        x.build = "20991231-000000".into();
        assert!(provenance(&resign(&x), &rk).unwrap_err().contains("RELEASE SIGNATURE INVALID"));
        let mut x = m.clone();
        x.sha256[0] ^= 1;
        assert!(provenance(&x, &rk).unwrap_err().contains("RELEASE SIGNATURE INVALID"));
    }

    #[test]
    fn a_malformed_statement_is_refused() {
        let rk = [ed25519::public_key(&REL)];
        let m = manifest(&release_pkg("v0.3.0"));
        type Change = fn(&mut Vec<(String, String)>);
        let cases: [(&str, Change); 6] = [
            ("once", |e| e.retain(|(k, _)| k != "attestation")),
            ("once", |e| e.insert(0, ("release".into(), "v0.3.0".into()))),
            ("order", |e| e.push(("later".into(), "x".into()))),
            ("order", |e| e.swap(1, 2)),
            ("32 hex", |e| e.iter_mut().find(|(k, _)| k == "attestation").unwrap().1 = "abc".into()),
            ("key id", |e| e.last_mut().unwrap().1 = "nonsense".into()),
        ];
        for (why, change) in cases {
            let mut x = m.clone();
            change(&mut x.extra);
            let e = provenance(&x, &rk).unwrap_err();
            assert!(e.contains("RELEASE STATEMENT INVALID") && e.contains(why), "{why}: {e}");
        }
        for t in
            ["0.3.0", "v", "vx", "v0.3", "v0.3.0.1", "v0.3.0-", "v0.3.0 x", "v0/3", "v0.3.0\u{0661}", "v\u{0661}.2.3"]
        {
            assert!(!tag_ok(t), "{t}");
        }
        assert!(tag_ok("v0.3.0") && tag_ok("v1.2.3-rc.1") && tag_ok("v10.0.0+b2"));
        // as long as tools/release-verify.py takes it: the header bounds the length
        assert!(tag_ok(&format!("v1.2.{}", "1".repeat(40))));
    }

    #[test]
    fn a_build_without_this_check_still_takes_a_release() {
        // the statement is three further lines: the package signature, the image check and the line order hold
        let p = release_pkg("v0.3.0");
        let (h, img) = verify(&p, &[ed25519::public_key(&SEED)], Backend::StockRecovery).unwrap();
        assert_eq!(img, b"image");
        let keys: Vec<&str> = h.manifest.extra.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["trial", "release", "attestation", "rsig"]);
        assert!(build_with(&SEED, "b", "k", b"i", &[("rsig", "x")]).is_err(), "only build_release adds the statement");
        let bad = Release { seed: REL, tag: "0.3", attestation: ATT };
        assert!(build_release(&SEED, &bad, "b", "k", b"i", &[]).is_err());
    }
}
