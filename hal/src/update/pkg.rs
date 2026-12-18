// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The update package `.oosupd`: a signed text header, then the boot image for `recovery`.
//!
//! ```text
//! OOS-UPDATE 1
//! target dho900-recovery
//! build 20261105-165012
//! kernel 6.12.115+
//! size 30689280
//! sha256 <64 hex digits of the image>
//! key <16 hex digits: first 8 bytes of SHA-256 of the signing public key>
//! sig <128 hex digits: Ed25519 over every header byte before this line>
//!                                  <- empty line
//! <size bytes of image>
//! ```
//!
//! Readable with `head -9`. The signature covers the header up to and including the newline before `sig`, and the
//! header names the image's SHA-256, so it covers the image too. The signed size must end exactly at EOF.
//! The line order is fixed (the parsed header must print back to exactly the signed bytes), and the unsigned `sig` line
//! is taken only as `sign_manifest` writes it. Later versions can add `name value` lines between `sha256` and `key`.
//!
//! The target names the board family and how its image is started (`card::Backend::update_target`):
//! `<family>-recovery` (`dho900-recovery`) for `recovery` of the stock card, which the stock loader starts;
//! `<family>-uboot` for a card of our own with U-Boot. A package is installed only by an image of its family started
//! the same way.

use super::card::Backend;
use super::ed25519;
use super::hash::{hex, lower_hex, sha256, unhex, Sha256};

pub const MAGIC: &str = "OOS-UPDATE 1";
/// Longest header accepted.
pub const MAX_HEADER: usize = 4096;

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub target: String,
    /// Build id, `YYYYMMDD-HHMMSS` (UTC) first: compared as text for the downgrade check.
    pub build: String,
    pub kernel: String,
    pub size: u64,
    pub sha256: [u8; 32],
    pub key: [u8; 8],
    /// Further signed `name value` lines, in order.
    pub extra: Vec<(String, String)>,
}

/// What a package for this family names as its target when its image is started by `backend`.
pub fn target(backend: Backend) -> String {
    backend.update_target(&crate::target::ACTIVE)
}

/// The way of starting a package's target names, for this family; None for a target of another family.
pub fn backend_of(t: &str) -> Option<Backend> {
    Backend::ALL.into_iter().find(|b| target(*b) == t)
}

impl Manifest {
    /// The signed part of the header.
    pub fn signed_text(&self) -> String {
        let mut s = format!(
            "{}\ntarget {}\nbuild {}\nkernel {}\nsize {}\nsha256 {}\n",
            MAGIC,
            self.target,
            self.build,
            self.kernel,
            self.size,
            hex(&self.sha256)
        );
        for (k, v) in &self.extra {
            s.push_str(&format!("{} {}\n", k, v));
        }
        s.push_str(&format!("key {}\n", hex(&self.key)));
        s
    }

    /// The build id's sortable part (first word).
    pub fn build_key(&self) -> &str {
        self.build.split_whitespace().next().unwrap_or("")
    }
}

/// Key id: the first 8 bytes of SHA-256 of the public key.
pub fn key_id(pk: &[u8; 32]) -> [u8; 8] {
    let h = sha256(pk);
    let mut id = [0u8; 8];
    id.copy_from_slice(&h[..8]);
    id
}

/// Header + image for the stock loader, signed with `seed`.
pub fn build(seed: &[u8; 32], build: &str, kernel: &str, image: &[u8]) -> Result<Vec<u8>, String> {
    build_with(seed, build, kernel, image, &[])
}

/// `build` with further signed `name value` lines (e.g. `trial kexec`, `kexec::LINE`).
pub fn build_with(
    seed: &[u8; 32],
    build: &str,
    kernel: &str,
    image: &[u8],
    extra: &[(&str, &str)],
) -> Result<Vec<u8>, String> {
    build_for(seed, Backend::StockRecovery, build, kernel, image, extra)
}

/// `build_with` for an image started by `backend` (its target, `target`).
pub fn build_for(
    seed: &[u8; 32],
    backend: Backend,
    build: &str,
    kernel: &str,
    image: &[u8],
    extra: &[(&str, &str)],
) -> Result<Vec<u8>, String> {
    assemble(seed, backend, build, kernel, image, extra, None)
}

/// The release statement a release job adds (`release`, ADR 0106): the tag, the SHA-256 of the Sigstore bundle that
/// attests the image, and the release key that signs both with the header.
pub struct Release<'a> {
    pub seed: [u8; 32],
    pub tag: &'a str,
    pub attestation: [u8; 32],
}

/// `build_with`, and the release statement as the last further lines.
pub fn build_release(
    seed: &[u8; 32],
    rel: &Release,
    build: &str,
    kernel: &str,
    image: &[u8],
    extra: &[(&str, &str)],
) -> Result<Vec<u8>, String> {
    build_release_for(seed, Backend::StockRecovery, rel, build, kernel, image, extra)
}

/// `build_release` for an image started by `backend`.
pub fn build_release_for(
    seed: &[u8; 32],
    backend: Backend,
    rel: &Release,
    build: &str,
    kernel: &str,
    image: &[u8],
    extra: &[(&str, &str)],
) -> Result<Vec<u8>, String> {
    if !super::release::tag_ok(rel.tag) {
        return Err(format!("release '{}' is not a tag vX.Y.Z", rel.tag));
    }
    assemble(seed, backend, build, kernel, image, extra, Some(rel))
}

fn assemble(
    seed: &[u8; 32],
    backend: Backend,
    build: &str,
    kernel: &str,
    image: &[u8],
    extra: &[(&str, &str)],
    rel: Option<&Release>,
) -> Result<Vec<u8>, String> {
    for (n, v) in [("build", build), ("kernel", kernel)] {
        if v.is_empty() || v.contains('\n') {
            return Err(format!("{} must be one non-empty line", n));
        }
    }
    let fixed = ["target", "build", "kernel", "size", "sha256", "key", "sig"];
    for (k, v) in extra {
        if k.is_empty()
            || k.contains([' ', '\n'])
            || v.contains('\n')
            || fixed.contains(k)
            || super::release::LINES.contains(k)
        {
            return Err(format!("bad extra header line '{} {}'", k, v));
        }
    }
    let pk = ed25519::public_key(seed);
    let mut m = Manifest {
        target: target(backend),
        build: build.into(),
        kernel: kernel.into(),
        size: image.len() as u64,
        sha256: sha256(image),
        key: key_id(&pk),
        extra: extra.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    };
    if let Some(r) = rel {
        m.extra.push(("release".into(), r.tag.into()));
        m.extra.push(("attestation".into(), hex(&r.attestation)));
        let rsig = super::release::sign(&r.seed, &m);
        m.extra.push(("rsig".into(), rsig));
    }
    sign_manifest(seed, &m, image)
}

/// The package of `m` and `image`, its header signed with `seed` as it stands (`m.key` is the id of `seed`'s key).
/// Anyone who holds a trusted key can do this with any lines: what a reader takes from such a header is held by its
/// own checks (`verify_header`, `release::provenance`).
pub fn sign_manifest(seed: &[u8; 32], m: &Manifest, image: &[u8]) -> Result<Vec<u8>, String> {
    let m = Manifest { key: key_id(&ed25519::public_key(seed)), ..m.clone() };
    let text = m.signed_text();
    let sig = ed25519::sign(seed, text.as_bytes());
    let mut out = format!("{}sig {}\n\n", text, hex(&sig)).into_bytes();
    if out.len() > MAX_HEADER {
        return Err("header too long".into());
    }
    out.extend_from_slice(image);
    Ok(out)
}

/// A header that parsed and whose signature checked against one of `keys`.
#[derive(Clone, Debug)]
pub struct Header {
    pub manifest: Manifest,
    /// Byte offset of the image in the package.
    pub data_offset: usize,
}

/// Parse and verify the header at the start of `pkg` (the image is not looked at: see `check_image`).
pub fn verify_header(pkg: &[u8], keys: &[[u8; 32]]) -> Result<Header, String> {
    let lim = pkg.len().min(MAX_HEADER);
    let end = pkg[..lim]
        .windows(2)
        .position(|w| w == b"\n\n")
        .ok_or("not an OOS update package (no header end in the first 4 KiB)")?;
    let text = std::str::from_utf8(&pkg[..end + 1]).map_err(|_| "header is not text")?;
    let mut lines = text.lines();
    if lines.next() != Some(MAGIC) {
        return Err(format!("not an OOS update package (first line is not '{}')", MAGIC));
    }
    let sig_at = text.rfind("\nsig ").ok_or("header has no signature line")? + 1;
    let signed = &text[..sig_at];
    let sig_line = text[sig_at..].trim_end_matches('\n');
    if sig_line.contains('\n') {
        return Err("signature line is not the last header line".into());
    }
    // only the spelling `sign_manifest` writes: `sig`, one space, 128 lowercase hex digits, the newline. The line is
    // not signed: in another spelling the same header would be another file, under another SHA-256
    let sig: [u8; 64] = lower_hex(&sig_line[4..]).ok_or("signature line is not 128 lowercase hex digits")?;
    let mut m = Manifest {
        target: String::new(),
        build: String::new(),
        kernel: String::new(),
        size: 0,
        sha256: [0; 32],
        key: [0; 8],
        extra: Vec::new(),
    };
    let (mut have_size, mut have_sha, mut have_key) = (false, false, false);
    for l in signed.lines().skip(1) {
        let (k, v) = l.split_once(' ').ok_or_else(|| format!("bad header line '{}'", l))?;
        match k {
            "target" => m.target = v.into(),
            "build" => m.build = v.into(),
            "kernel" => m.kernel = v.into(),
            "size" => {
                m.size = v.parse().map_err(|_| "bad size")?;
                have_size = true
            }
            "sha256" => {
                m.sha256 = unhex(v).and_then(|b| b.try_into().ok()).ok_or("bad sha256")?;
                have_sha = true
            }
            "key" => {
                m.key = unhex(v).and_then(|b| b.try_into().ok()).ok_or("bad key id")?;
                have_key = true
            }
            _ => m.extra.push((k.into(), v.into())),
        }
    }
    if !(have_size && have_sha && have_key) || m.build.is_empty() || m.target.is_empty() {
        return Err("header misses target, build, size, sha256 or key".into());
    }
    let pk = keys
        .iter()
        .find(|pk| key_id(pk) == m.key)
        .ok_or_else(|| format!("signed with an unknown key ({}); this unit trusts {}", hex(&m.key), key_list(keys)))?;
    if !ed25519::verify(pk, signed.as_bytes(), &sig) {
        return Err("SIGNATURE INVALID: the header was changed or not signed with this key".into());
    }
    // the parsed fields must be exactly what was signed (no duplicate or reordered line slipped through)
    if m.signed_text() != signed {
        return Err("header lines are not in the canonical order".into());
    }
    Ok(Header { manifest: m, data_offset: end + 2 })
}

fn key_list(keys: &[[u8; 32]]) -> String {
    if keys.is_empty() {
        return "no key".into();
    }
    keys.iter().map(|k| hex(&key_id(k))).collect::<Vec<_>>().join(", ")
}

/// Full check of a package in memory: signature, target (this family, its image started by `backend`), size and
/// SHA-256 of the image. Returns the header and the image.
pub fn verify<'a>(pkg: &'a [u8], keys: &[[u8; 32]], backend: Backend) -> Result<(Header, &'a [u8]), String> {
    let h = verify_header(pkg, keys)?;
    let m = &h.manifest;
    check_target(m, backend)?;
    let len = usize::try_from(m.size).map_err(|_| "image end offset overflows")?;
    let end = h.data_offset.checked_add(len).ok_or("image end offset overflows")?;
    if end > pkg.len() {
        return Err(format!(
            "image is {} bytes, the header says {} (truncated download?)",
            pkg.len() - h.data_offset,
            m.size
        ));
    }
    if end < pkg.len() {
        let n = pkg.len() - end;
        return Err(format!("package has {} trailing byte{} after the image", n, if n == 1 { "" } else { "s" }));
    }
    let img = &pkg[h.data_offset..end];
    let mut s = Sha256::new();
    for c in img.chunks(1 << 20) {
        s.update(c);
    }
    if s.finish() != m.sha256 {
        return Err("IMAGE SHA-256 MISMATCH: the package is damaged".into());
    }
    Ok((h, img))
}

/// The package names this family and `backend` as its target.
pub fn check_target(m: &Manifest, backend: Backend) -> Result<(), String> {
    let want = target(backend);
    if m.target == want {
        return Ok(());
    }
    Err(match backend_of(&m.target) {
        Some(b) => format!(
            "package is for '{}', an image started by {}; this image is started by {} and takes '{}'",
            m.target,
            b.describe(),
            backend.describe(),
            want
        ),
        None => format!("package is for '{}', this unit takes '{}'", m.target, want),
    })
}

/// Public keys from text: one 64-digit hex key per line, `#` starts a comment.
pub fn parse_keys(text: &str) -> Vec<[u8; 32]> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .filter_map(|l| unhex(l.split_whitespace().next()?).and_then(|b| b.try_into().ok()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: [u8; 32] = [42; 32];
    const STOCK: Backend = Backend::StockRecovery;

    #[test]
    #[cfg(oos_board = "dho")]
    fn round_trip_and_tampering() {
        let img: Vec<u8> = (0..5000u32).map(|i| (i * 13) as u8).collect();
        let pk = ed25519::public_key(&SEED);
        let pkg = build(&SEED, "20261105-170000 kernel 6.12.115+", "6.12.115+", &img).unwrap();
        let (h, data) = verify(&pkg, &[pk], STOCK).unwrap();
        assert_eq!(data, &img[..]);
        assert_eq!(h.manifest.build_key(), "20261105-170000");
        assert_eq!(h.manifest.size, 5000);
        assert!(std::str::from_utf8(&pkg[..h.data_offset])
            .unwrap()
            .starts_with("OOS-UPDATE 1\ntarget dho900-recovery\n"));

        // unknown key
        let other = ed25519::public_key(&[1; 32]);
        assert!(verify(&pkg, &[other], STOCK).unwrap_err().contains("unknown key"));
        // changed header byte (build id)
        let mut p2 = pkg.clone();
        let at = p2.windows(8).position(|w| w == b"20261105").unwrap();
        p2[at + 7] = b'9';
        assert!(verify(&p2, &[pk], STOCK).unwrap_err().contains("SIGNATURE INVALID"));
        // changed image byte
        let mut p3 = pkg.clone();
        let n = p3.len();
        p3[n - 10] ^= 1;
        assert!(verify(&p3, &[pk], STOCK).unwrap_err().contains("SHA-256 MISMATCH"));
        // truncated
        assert!(verify(&pkg[..pkg.len() - 1], &[pk], STOCK).unwrap_err().contains("truncated"));
        // a line added after the signature is not accepted as part of the header
        let text_end = h.data_offset - 1;
        let mut p4 = pkg[..text_end].to_vec();
        p4.extend_from_slice(b"target other\n\n");
        p4.extend_from_slice(&img);
        assert!(verify(&p4, &[pk], STOCK).is_err());
        // not a package at all
        assert!(verify(b"ANDROID!....", &[pk], STOCK).is_err());
    }

    #[test]
    fn extra_lines_are_signed_and_kept() {
        let pk = ed25519::public_key(&SEED);
        let pkg = build_with(&SEED, "20261108-080000", "6.12.115+", b"image", &[("trial", "kexec")]).unwrap();
        let (h, _) = verify(&pkg, &[pk], STOCK).unwrap();
        assert_eq!(h.manifest.extra, vec![("trial".to_string(), "kexec".to_string())]);
        let mut p2 = pkg.clone();
        let at = p2.windows(5).position(|w| w == b"kexec").unwrap();
        p2[at] = b'K';
        assert!(verify(&p2, &[pk], STOCK).unwrap_err().contains("SIGNATURE INVALID"));
        assert!(build_with(&SEED, "b", "k", b"i", &[("size", "1")]).is_err());
    }

    /// The stock loader keeps the family's target, the one every package had before; U-Boot has a target of its own.
    /// Every family and way of starting has its own target.
    #[test]
    fn the_target_names_family_and_backend() {
        use crate::target::FAMILIES;
        assert_eq!(target(STOCK), crate::target::ACTIVE.update_target);
        let mut all: Vec<String> = FAMILIES.iter().flat_map(|t| Backend::ALL.map(|b| b.update_target(t))).collect();
        assert_eq!(all[..4], ["dho900-recovery", "dho900-uboot", "mho900-recovery", "mho900-uboot"]);
        for t in FAMILIES {
            let family = t.update_target.strip_suffix("-recovery").expect("a family's target ends in -recovery");
            assert_eq!(Backend::Uboot.update_target(t), format!("{}-uboot", family));
        }
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), FAMILIES.len() * Backend::ALL.len());
        for b in Backend::ALL {
            assert_eq!(backend_of(&target(b)), Some(b));
            assert_eq!(Backend::from_name(b.name()), Some(b));
        }
        assert_eq!(backend_of("other-recovery"), None);
    }

    /// A package for one way of starting is refused by the other, and says what it is for.
    #[test]
    fn a_package_is_refused_by_the_other_backend() {
        let pk = ed25519::public_key(&SEED);
        let uboot = build_for(&SEED, Backend::Uboot, "20261108-080000", "k", b"image", &[]).unwrap();
        let stock = build(&SEED, "20261108-080000", "k", b"image").unwrap();
        assert!(verify(&uboot, &[pk], Backend::Uboot).is_ok());
        assert!(verify(&stock, &[pk], STOCK).is_ok());
        let e = verify(&uboot, &[pk], STOCK).unwrap_err();
        assert!(e.contains("started by U-Boot") && e.contains(&target(Backend::Uboot)), "{}", e);
        let e = verify(&stock, &[pk], Backend::Uboot).unwrap_err();
        assert!(e.contains("started by the stock loader") && e.contains(&target(STOCK)), "{}", e);
    }

    #[test]
    fn key_file() {
        let pk = ed25519::public_key(&SEED);
        let text = format!("# OOS update keys\n{}  test key 2026-11-05\n\nzz\n", hex(&pk));
        assert_eq!(parse_keys(&text), vec![pk]);
    }
}
