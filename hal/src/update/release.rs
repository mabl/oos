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
//! The hex digits are lowercase and `rsig` has one space between its two values: the one spelling `sign` writes. The
//! release key does not sign its own `rsig` line, and anyone can sign a header again with the public community key,
//! so any other spelling of a statement is refused as malformed rather than read as the same statement.

use super::ed25519;
use super::hash::{hex, lower_hex};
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
    let Some(attestation) = lower_hex::<32>(a[0]) else {
        return bad("the attestation is not 32 hex bytes");
    };
    let parts = s[0].split_once(' ').and_then(|(k, g)| Some((lower_hex::<8>(k)?, lower_hex::<64>(g)?)));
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
        assert_eq!(m.extra.last().unwrap().1, sign(&REL, &m), "the statement is the spelling sign writes");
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

    /// The header of `oos-0.3.0-rc.1.oosupd` as the release job of `image.yml` wrote it: signed with the community key,
    /// its statement with the release key of keys/release.pub.
    const RC1: &str = "OOS-UPDATE 1\n\
        target dho900-recovery\n\
        build 20261213-132136 kernel 6.12.115+\n\
        kernel 6.12.115+\n\
        size 49080320\n\
        sha256 f434e821a9f48fe8dbb2865932dfea4b5e22747b16eb7a891ffb6dc95535c9c7\n\
        trial kexec\n\
        handoff slot-v1\n\
        staged-key f73d56d8b05852c2fbbb2bcc79ac03420d885df19df3c5405e0958485191ffcf\n\
        release v0.3.0-rc.1\n\
        attestation ec395b808c9b92d13d63b08f16fc6b427eb122985c7e470f5091194f5a872df5\n\
        rsig 23cf1546103e31fe 18cbf582fc16a09e7cbf5ba19b485a9446f0470350e055b328fdf37bcb54dea95b10e43f864242c222d4331\
        305d8e8de7a94995a5d61dc43b586cf09696cf901\n\
        key 1d64e92f58d378be\n\
        sig 4054209b72c139313e326a88115be59c76408052480ad53c48c6795c04a62dedc70e91cfbbc3b4f0ece82eb3153039a75c76c2ad14\
        00a56ab166664c0da90a00\n\n";

    #[test]
    fn a_real_release_header_is_a_release() {
        let h = crate::update::pkg::verify_header(RC1.as_bytes(), &crate::update::trusted_keys()).unwrap();
        let rk = crate::update::release_keys();
        let p = provenance(&h.manifest, &rk).unwrap();
        assert!(matches!(&p, Provenance::Release { tag, .. } if tag == "v0.3.0-rc.1"), "{p:?}");
        // and the spelling the tree writes is the release job's, byte for byte
        let (k, g) = h.manifest.extra.last().unwrap().1.split_once(' ').unwrap();
        assert_eq!((k.len(), g.len()), (16, 128));
        let Provenance::Release { key, attestation, .. } = p else { unreachable!() };
        assert_eq!(h.manifest.extra.last().unwrap().1, format!("{} {}", hex(&key), g));
        assert_eq!(h.manifest.extra[h.manifest.extra.len() - 2].1, hex(&attestation));
    }

    #[test]
    fn a_package_signature_is_taken_only_in_the_spelling_sign_manifest_writes() {
        use crate::update::kexec::{self, staged};
        use crate::update::pkg::{build_with, sign_manifest, verify_header};
        let keys = crate::update::trusted_keys();
        // a dev package as `oos-update pack` writes it (boot/build-dev-image.sh), a release package, the rc.1 header
        let pk = ed25519::public_key(&SEED);
        let dev = build_with(&SEED, "20261215-120000", "6.12.115+", b"image", &[kexec::LINE, staged::LINE]).unwrap();
        let rc1 = verify_header(RC1.as_bytes(), &keys).unwrap().manifest;
        for (p, k) in [(dev, vec![pk]), (release_pkg("v0.3.0"), vec![pk]), (RC1.as_bytes().to_vec(), keys)] {
            let h = verify_header(&p, &k).unwrap_or_else(|e| panic!("{e}"));
            let at = p.windows(5).position(|w| w == b"\nsig ").unwrap() + 5;
            assert_eq!(&p[at + 128..h.data_offset], b"\n\n");
            let sig = std::str::from_utf8(&p[at..at + 128]).unwrap().to_string();
            assert_eq!(hex(&lower_hex::<64>(&sig).unwrap()), sig, "the spelling `hex` writes");
            // one capital: the first and the last letter
            let cap = |i: usize| format!("{}{}{}", &sig[..i], sig[i..i + 1].to_uppercase(), &sig[i + 1..]);
            let (first, last) = (sig.find(char::is_alphabetic).unwrap(), sig.rfind(char::is_alphabetic).unwrap());
            let respelled = [
                sig.to_uppercase(),
                cap(first),
                cap(last),
                format!(" {sig}"),
                format!("\t{sig}"),
                format!("{sig} "),
                format!("{sig}\t"),
                format!("{sig}\r"),
                format!("{sig}\u{a0}"),
                format!("{sig}00"),
                sig[..126].to_string(),
                format!("0x{}", &sig[2..]),
                format!("+{}", &sig[1..]),
            ];
            for v in respelled {
                let mut q = p[..at].to_vec();
                q.extend_from_slice(format!("{v}\n\n").as_bytes());
                q.extend_from_slice(&p[h.data_offset..]);
                let e = verify_header(&q, &k).unwrap_err();
                assert!(e.contains("signature line is not 128 lowercase hex digits"), "sig {v:?}: {e}");
            }
        }
        // the rc.1 header signed again as it stands is still taken, and still a release
        let again = sign_manifest(&SEED, &rc1, b"").unwrap();
        let m = verify_header(&again, &[pk]).unwrap().manifest;
        assert!(matches!(provenance(&m, &crate::update::release_keys()), Ok(Provenance::Release { .. })));
    }

    #[test]
    fn a_statement_in_another_spelling_is_refused() {
        // anyone can sign a header again with the public community key, and the release key does not sign its own
        // rsig line: the statement is taken only in the one spelling `sign` writes
        let rc1 = crate::update::pkg::verify_header(RC1.as_bytes(), &crate::update::trusted_keys()).unwrap().manifest;
        let ours = manifest(&release_pkg("v0.3.0"));
        // the header only: rc1 names an image of 47 MiB
        let resign = |m: &Manifest| {
            let p = crate::update::pkg::sign_manifest(&SEED, m, b"").unwrap();
            crate::update::pkg::verify_header(&p, &[ed25519::public_key(&SEED)]).unwrap().manifest
        };
        for (m, rk) in [(rc1, crate::update::release_keys()), (ours, vec![ed25519::public_key(&REL)])] {
            assert!(matches!(provenance(&resign(&m), &rk), Ok(Provenance::Release { .. })), "re-signed as it was");
            let rsig = m.extra.last().unwrap().1.clone();
            let att = m.extra[m.extra.len() - 2].1.clone();
            let (k, g) = rsig.split_once(' ').unwrap();
            let rsigs = [
                format!("{k}  {g}"),
                format!(" {rsig}"),
                format!("{rsig} "),
                format!("{k}\t{g}"),
                format!("{k} {g}\t"),
                rsig.to_uppercase(),
                format!("{} {g}", k.to_uppercase()),
                format!("{k} {}", g.to_uppercase()),
                format!("{k} {}", &g[..126]),
                format!("{k} {g}00"),
                format!("{} {g}", &k[..14]),
                format!("{k}00 {g}"),
                format!("{k}{g}"),
                format!("{k} {g} {g}"),
                String::new(),
                " ".into(),
            ];
            for v in rsigs {
                let mut x = m.clone();
                x.extra.last_mut().unwrap().1 = v.clone();
                let e = provenance(&resign(&x), &rk).unwrap_err();
                assert!(e.contains("RELEASE STATEMENT INVALID") && e.contains("rsig"), "rsig {v:?}: {e}");
            }
            for v in [att.to_uppercase(), format!(" {att}"), format!("{att} "), format!("{att}\t"), att[..62].into()] {
                let mut x = m.clone();
                let n = x.extra.len();
                x.extra[n - 2].1 = v.clone();
                let e = provenance(&resign(&x), &rk).unwrap_err();
                assert!(e.contains("RELEASE STATEMENT INVALID") && e.contains("32 hex"), "attestation {v:?}: {e}");
            }
        }
    }

    #[test]
    fn lower_hex_takes_only_the_spelling_hex_writes() {
        assert_eq!(lower_hex::<2>("00ff"), Some([0, 255]));
        assert_eq!(lower_hex::<1>(&hex(&[0xab])), Some([0xab]));
        for s in ["00FF", "00Ff", " 00ff", "00ff ", "00\tff", "0ff", "00ff0", "000ff", "", "+0ff", "-0ff", "00fg"] {
            assert_eq!(lower_hex::<2>(s), None, "{s:?}");
        }
        assert_eq!(lower_hex::<0>(""), Some([]));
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
