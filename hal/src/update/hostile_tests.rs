// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Hostile input for the update (ADR 0047): the package a browser or a stick brings, the boot image in it and on
//! the card, its ramdisk and device tree, the trusted keys file and the state file. Each test states the contract it
//! holds its reader to; the generator and the list of findings that still stand are in `crate::hostile`.

use super::card::{check_image, image_header, IMAGE_MAX};
use super::fdt::{rsce_file, Fdt, Node};
use super::inflate::{cpio_file, gunzip, image_build, inflate};
use super::tests::{bootimg, bootimg_build, bootimg_second, package, pk, SEED};
use super::*;
use crate::hostile::run;

/// `pkg::verify` and `pkg::verify_header` (an update package from the web page or a stick): return for any bytes;
/// a package they take carries one of the signed headers byte for byte, its unsigned `sig` line included, and the
/// image that header names, whatever was changed around them.
#[test]
fn hostile_update_packages() {
    let with_line =
        pkg::build_with(&SEED, "20261105-170000 two", "6.12.115+", &bootimg(2), &[("trial", "kexec")]).unwrap();
    let files = [package(1, "20261105-165012"), with_line];
    let signed: Vec<(pkg::Manifest, Vec<u8>)> = files
        .iter()
        .map(|f| {
            pkg::verify(f, &[pk()], card::Backend::StockRecovery).map(|(h, img)| (h.manifest, img.to_vec())).unwrap()
        })
        .collect();
    // the same signature in other spellings: capitals, a second space, a space, tab or CR at the end
    let at = files[0].windows(5).position(|w| w == b"\nsig ").unwrap() + 5;
    let respell = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut p = files[0].clone();
        f(&mut p);
        p
    };
    let others = [
        respell(&|p| p[at..at + 128].make_ascii_uppercase()),
        respell(&|p| p.insert(at, b' ')),
        respell(&|p| p.insert(at + 128, b' ')),
        respell(&|p| p.insert(at + 128, b'\t')),
        respell(&|p| p.insert(at + 128, b'\r')),
    ];
    let seeds: Vec<&[u8]> = files.iter().chain(&others).map(|f| f.as_slice()).collect();
    run("update::pkg::verify", &seeds, 8, |b| {
        if let Ok(h) = pkg::verify_header(b, &[pk()]) {
            let header = b.get(..h.data_offset);
            if header.is_none() || !files.iter().any(|f| f.get(..h.data_offset) == header) {
                return Err(format!("took a header that was not signed in this spelling: {:?}", h.manifest));
            }
        }
        match pkg::verify(b, &[pk()], card::Backend::StockRecovery) {
            Ok((h, img)) if !signed.iter().any(|s| s.0 == h.manifest && s.1 == img) => {
                Err(format!("took a package of build {:?} that was never signed", h.manifest.build))
            }
            Err(e) if e.is_empty() => Err("refused without a message".into()),
            _ => Ok(()),
        }
    });
}

#[test]
fn hostile_update_rejects_overflowing_payload_end() {
    let image = bootimg(1);
    let valid = package(1, "20261105-165012");
    let keys = [pk()];
    let (header, data) = pkg::verify(&valid, &keys, card::Backend::StockRecovery).unwrap();
    assert_eq!(data, image);

    // Keep the signature valid so verification reaches the signed length.
    let mut manifest = header.manifest;
    manifest.size = u64::MAX - 1;
    let overflow = pkg::sign_manifest(&SEED, &manifest, &image).unwrap();
    assert_eq!(pkg::verify(&overflow, &keys, card::Backend::StockRecovery).unwrap_err(), "image end offset overflows");
}

#[test]
fn hostile_update_rejects_trailing_bytes_before_hashing() {
    let mut trailing = package(1, "20261105-165012");
    let keys = [pk()];
    let (header, _) = pkg::verify(&trailing, &keys, card::Backend::StockRecovery).unwrap();
    trailing[header.data_offset] ^= 1;
    trailing.push(0);
    assert_eq!(
        pkg::verify(&trailing, &keys, card::Backend::StockRecovery).unwrap_err(),
        "package has 1 trailing byte after the image"
    );
    trailing.push(0);
    assert_eq!(
        pkg::verify(&trailing, &keys, card::Backend::StockRecovery).unwrap_err(),
        "package has 2 trailing bytes after the image"
    );
}

/// `pkg::parse_keys` (`/etc/oos/trusted-keys`, a file of the image): returns for any text; every key it gives is the
/// first word of a line outside its comment, 64 hex digits, and there are not more keys than such words.
#[test]
fn hostile_trusted_keys() {
    let file = format!("# trusted keys\n{}  # release\n\n{}\nnot a key\n", hash::hex(&pk()), hash::hex(&[0x5a; 32]));
    let seeds: [&[u8]; 1] = [file.as_bytes()];
    run("update::pkg::parse_keys", &seeds, 1, |b| {
        let text = String::from_utf8_lossy(b);
        let keys = pkg::parse_keys(&text);
        let key_of = |l: &'_ str| l.split('#').next().and_then(|l| l.split_whitespace().next()).map(str::to_string);
        let words: Vec<String> = text.lines().filter_map(key_of).map(|w| w.to_ascii_lowercase()).collect();
        match keys.iter().find(|k| !words.contains(&hash::hex(&k[..]))) {
            Some(k) => Err(format!("a key that is no first word of a line outside its comment: {}", hash::hex(k))),
            None if keys.len() > words.len() => Err("more keys than lines with a word".into()),
            None => Ok(()),
        }
    });
}

// Break it catches: a plus sign taken for a hex digit (#181)
#[test]
fn hostile_unhex_takes_a_plus_sign() {
    assert_eq!(hash::unhex("+f"), None);
    assert!(pkg::parse_keys(&format!("{}+f\n", "00".repeat(31))).is_empty());
}

// Break it catches: a table longer than its container, read entry by entry up to 2^32 times (#181)
#[test]
fn hostile_rsce_table_not_bounded() {
    let mut b = rsce(fdt::TREE, b"tree");
    assert_eq!(rsce_file(&b, fdt::TREE), Ok(&b"tree"[..]));
    b[10] = 0; // entries of no blocks: every entry is the first
    assert_eq!(rsce_file(&b, fdt::TREE), Ok(&b"tree"[..]), "one entry of no blocks is still the first");
    b[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(rsce_file(&b, fdt::TREE).is_err(), "a table of 2^32 - 1 entries in a container of {} bytes", b.len());
    b[12..16].copy_from_slice(&2u32.to_le_bytes());
    assert!(rsce_file(&b, fdt::TREE).is_err(), "two entries of no blocks");
    // entries of one block: a table of three from block 1 ends at byte 2048, past the end of the container
    (b[10], b[12]) = (1, 3);
    assert!(rsce_file(&b, fdt::TREE).is_err(), "a table of three blocks from block 1 in {} bytes", b.len());
}

/// `card::image_header`, `card::check_image`, `kexec::parts`, `kexec::tree_at` and `inflate::image_build` (the boot
/// image of a package, and the ones read back from the card): return for any bytes; an image they take fits
/// `recovery`, has 2048-byte pages, and its three sections lie inside the bytes one after the other.
#[test]
fn hostile_boot_images() {
    let files = [bootimg(1), bootimg_build(2, "20261105-165012"), bootimg_second(3, vec![0x33; 4000])];
    let seeds: Vec<&[u8]> = files.iter().map(|f| f.as_slice()).collect();
    run("update::card::check_image", &seeds, 16, |b| {
        if let Ok(i) = image_header(b) {
            if i.len > IMAGE_MAX || i.len < 2048 || i.len % 2048 != 0 {
                return Err(format!("a header for an image of {} bytes", i.len));
            }
            match kexec::tree_at(b) {
                Some((at, _)) if at >= 2048 && at <= i.len => {}
                other => return Err(format!("the device tree section at {other:?} in an image of {} bytes", i.len)),
            }
        }
        if let Ok(i) = check_image(b) {
            let Ok((k, r, s)) = kexec::parts(b) else { return Err("a checked image without its sections".into()) };
            if i.len > b.len() || 2048 + k.len() + r.len() + s.len() > i.len || k.is_empty() {
                return Err(format!("sections of {}, {} and {} bytes in {}", k.len(), r.len(), s.len(), i.len));
            }
        }
        if image_build(b).is_some_and(|build| build.is_empty() || build != build.trim()) {
            return Err("an empty build name".into());
        }
        Ok(())
    });
}

/// `inflate::gunzip`, `inflate::inflate` and `inflate::cpio_file` (the ramdisk of an image): return for any bytes;
/// what is unpacked is at most the limit given; a file found in an archive lies inside it.
#[test]
fn hostile_ramdisks() {
    let cpio = kexec::newc(&[("etc/oos-build", 0o100644, b"20261105-165012\n"), ("./bin/sh", 0o100755, &[7; 300])]);
    let stored = inflate::tests::gzip_stored(&cpio);
    // "hello hello hello hello\n" with fixed codes and a back reference, and with a name and a comment in the header
    let fixed = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x27, 0xb8, 0, 0]
        .iter()
        .chain(&[0u8; 8])
        .copied()
        .collect::<Vec<u8>>();
    let named = [&[0x1f, 0x8b, 8, 0x1c, 0, 0, 0, 0, 0, 3, 2, 0, 9, 9][..], b"name\0comment\0", &stored[10..]].concat();
    let seeds: [&[u8]; 4] = [&stored, &fixed, &named, &cpio];
    run("update::inflate::gunzip", &seeds, 4, |b| {
        const LIMIT: usize = 1 << 16;
        if let Ok(out) = gunzip(b, LIMIT) {
            if out.len() > LIMIT {
                return Err(format!("{} bytes out with a limit of {}", out.len(), LIMIT));
            }
        }
        if let Ok((out, used)) = inflate(b, LIMIT) {
            if out.len() > LIMIT || used > b.len() {
                return Err(format!("{} bytes out of {} of {} bytes in", out.len(), used, b.len()));
            }
        }
        for name in ["etc/oos-build", "bin/sh", ""] {
            if let Some(f) = cpio_file(b, name) {
                let inside =
                    b.as_ptr_range().start <= f.as_ptr_range().start && f.as_ptr_range().end <= b.as_ptr_range().end;
                if !inside {
                    return Err(format!("the file {name:?} of {} bytes lies outside the archive", f.len()));
                }
            }
        }
        Ok(())
    });
}

/// A tree as the loader hands one over, as a blob.
fn tree(bootargs: &[u8]) -> Vec<u8> {
    let node = |name: &str, props: &[(&str, &[u8])], kids: Vec<Node>| Node {
        name: name.into(),
        props: props.iter().map(|(k, v)| (k.to_string(), v.to_vec())).collect(),
        kids,
    };
    let root = node(
        "",
        &[("compatible", b"rigol,dho900\0"), ("#address-cells", &[0, 0, 0, 2])],
        vec![
            node("chosen", &[("bootargs", bootargs), ("linux,initrd-start", &[0, 0, 0, 0, 0x0a, 0x20, 0, 0])], vec![]),
            node("gpu@ff9a0000", &[("status", b"okay\0"), ("phandle", &[0, 0, 0, 7])], vec![node("port", &[], vec![])]),
            node("memory", &[("reg", &[0; 16])], vec![]),
        ],
    );
    Fdt { rsv: vec![(0x460_0000, 0x17000)], boot_cpu: 0, root }.to_bytes()
}

/// An RSCE container with one file.
fn rsce(name: &str, file: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 1024];
    b[..4].copy_from_slice(b"RSCE");
    (b[9], b[10]) = (1, 1);
    b[12..16].copy_from_slice(&1u32.to_le_bytes());
    b[512 + 4..512 + 4 + name.len()].copy_from_slice(name.as_bytes());
    b[512 + 260..512 + 264].copy_from_slice(&2u32.to_le_bytes());
    b[512 + 264..512 + 268].copy_from_slice(&(file.len() as u32).to_le_bytes());
    b.extend_from_slice(file);
    b
}

/// A tree of `depth` nodes, each inside the one before.
fn nested(depth: usize) -> Vec<u8> {
    let mut b = Vec::new();
    for v in [0xd00d_feedu32, 0, 56, 0, 40, 17, 16, 0, 0, 0] {
        b.extend_from_slice(&v.to_be_bytes());
    }
    b.extend_from_slice(&[0; 16]);
    b.extend([0, 0, 0, 1, 0, 0, 0, 0].repeat(depth));
    b.extend([0, 0, 0, 2].repeat(depth));
    b.extend_from_slice(&[0, 0, 0, 9]);
    let total = (b.len() as u32).to_be_bytes();
    b[4..8].copy_from_slice(&total);
    b[12..16].copy_from_slice(&total);
    b
}

// Break it catches: a tree nested so deep that writing or dropping it overflows the stack (#181)
#[test]
fn hostile_fdt_nesting_not_bounded() {
    let deepest = Fdt::parse(&nested(fdt::DEPTH_MAX)).expect("a tree of DEPTH_MAX levels is taken");
    assert_eq!(Fdt::parse(&deepest.to_bytes()), Ok(deepest));
    assert!(Fdt::parse(&nested(fdt::DEPTH_MAX + 1)).is_err(), "a tree one level deeper is taken");
    // 30 000 levels ended the process
    assert!(Fdt::parse(&nested(30_000)).is_err(), "a tree of 30 000 nested nodes is taken");
}

/// `Fdt::parse`, `Fdt::to_bytes`, `fdt::rsce_file` and `fdt::with_loader_changes` (the device tree section of an
/// image and the tree the running kernel got): return for any bytes; a tree taken is written as a blob that reads
/// as the same tree; a file found in a container lies inside it.
#[test]
fn hostile_device_trees() {
    let (old, running) = (tree(b"console=ttyS2\0"), tree(b"console=ttyS2 quiet\0"));
    let container = rsce(fdt::TREE, &old);
    let seeds: [&[u8]; 3] = [&old, &running, &container];
    run("update::fdt::parse", &seeds, 4, |b| {
        if let Ok(t) = Fdt::parse(b) {
            match Fdt::parse(&t.to_bytes()) {
                Ok(again) if again == t => {}
                other => return Err(format!("written out it reads as {:?}", other.map(|t| t.root.name))),
            }
        }
        if let Ok(f) = rsce_file(b, fdt::TREE) {
            if f.as_ptr_range().start < b.as_ptr_range().start || f.as_ptr_range().end > b.as_ptr_range().end {
                return Err(format!("a file of {} bytes outside the container", f.len()));
            }
        }
        for (new, was, now) in [(b, &old[..], &running[..]), (&old[..], b, &running[..]), (&old[..], &old[..], b)] {
            if let Ok((merged, _)) = fdt::with_loader_changes(new, was, now) {
                if Fdt::parse(&merged).is_err() {
                    return Err("the tree with the loader's changes is no tree".into());
                }
            }
        }
        Ok(())
    });
}

/// `State::parse` (the update state file on the data partition), `kexec::flags` and `kexec::segments_from` (the
/// kernel's command line and log): return for any text; a state read is written as text that reads as the same
/// state; an image entry has a length above zero; the segments start at a whole GiB at or above the first.
#[test]
fn hostile_update_state() {
    let entry = |build: &str, tag: u8| Entry { build: build.into(), sha256: [tag; 32], len: 30_689_280, release: None };
    let state = State {
        current: Some(entry("20261105-165012", 1)),
        previous: Some(entry("20261101-120000 older", 2)),
        trial: Some(1),
        persist: true,
        kexec: Some("20261106-090000".into()),
        event: "installed 20261105-165012".into(),
        ..State::default()
    };
    let log = "[    0.000000] GICv3: CPU0: using allocated LPI pending table @a340000\n\
               [    0.012345] ITS@0x00000000fee20000: allocated 65536 Devices @a380000 (flat, esz 8, psz 64K, shr 0)\n";
    let cmdline = "console=ttyS2 oos.kexec=install,downgrade,force root=/dev/ram0";
    let (full, empty) = (state.text(), State::default().text());
    let seeds: [&[u8]; 4] = [full.as_bytes(), empty.as_bytes(), log.as_bytes(), cmdline.as_bytes()];
    run("update::State::parse", &seeds, 1, |b| {
        let text = String::from_utf8_lossy(b);
        let s = State::parse(&text);
        if [&s.current, &s.previous].iter().any(|e| e.as_ref().is_some_and(|e| e.len == 0)) {
            return Err("an image of no bytes".into());
        }
        let again = State::parse(&s.text());
        if State::parse(&again.text()) != again {
            return Err(format!(
                "written out and read again it differs:\n  first:  {again:?}\n  text:   {:?}",
                again.text()
            ));
        }
        let _ = kexec::flags(&text);
        let from = kexec::segments_from(&text);
        if from < kexec::SEGMENTS_FROM || !from.is_multiple_of(1 << 30) {
            return Err(format!("segments from {from:#x}"));
        }
        Ok(())
    });
}

/// `release::provenance` (ADR 0106): the statement lines of a header signed with a package key, which anyone can do
/// with the public community key. It returns for any lines, a refusal says why, and it names a release only for the
/// statement the release key signed.
#[test]
fn hostile_release_statements() {
    use super::release::{provenance, Provenance};
    let rk = [ed25519::public_key(&[7; 32])];
    let rel = pkg::Release { seed: [7; 32], tag: "v0.3.0", attestation: [0xab; 32] };
    let good =
        pkg::build_release(&SEED, &rel, "20261207-120000", "6.12.115+", b"image", &[("trial", "kexec")]).unwrap();
    let base = pkg::verify(&good, &[pk()], card::Backend::StockRecovery).unwrap().0.manifest;
    let lines = |m: &pkg::Manifest| m.extra.iter().map(|(k, v)| format!("{} {}\n", k, v)).collect::<String>();
    let statement = lines(&base);
    let (head, rsig) = statement.split_at(statement.find("rsig ").unwrap());
    let seeds: Vec<String> = vec![
        statement.clone(),
        format!("{}{}", statement, statement),                      // duplicated
        format!("{}{}", rsig, head),                                // reordered
        format!("{}{}", head, &rsig[..rsig.len() / 2]),             // truncated signature
        format!("{}rsig {}\n", head, rsig[5..].replace(' ', "  ")), // a second space
        statement.replace("release v0.3.0", &format!("release v1.2.{}", "9".repeat(3000))), // oversized
        statement.replace("release v0.3.0", "release v0.3.0\u{202e}x"),
        statement.replace("release v0.3.0", "release "),
        statement.replace("release v0.3.0", "release v0.3.0 v0.4.0"),
        statement.replace("attestation ", "attestation  "),
        format!("trial kexec\nrelease v0.3.0\n{}", rsig),
    ];
    let seeds: Vec<&[u8]> = seeds.iter().map(|s| s.as_bytes()).collect();
    run("update::release::provenance", &seeds, 8, |b| {
        let Ok(text) = std::str::from_utf8(b) else { return Ok(()) };
        let mut m = base.clone();
        m.extra.clear();
        for l in text.lines() {
            // a header line as verify_header reads it: a name, a space, the value
            let Some((k, v)) = l.split_once(' ') else { return Ok(()) };
            m.extra.push((k.into(), v.into()));
        }
        let Ok(p) = pkg::sign_manifest(&SEED, &m, b"image") else { return Ok(()) };
        let Ok(h) = pkg::verify_header(&p, &[pk()]) else { return Ok(()) };
        let signed = lines(&h.manifest) == statement;
        match provenance(&h.manifest, &rk) {
            Ok(Provenance::Release { .. }) if !signed => {
                Err(format!("named a release the release key never signed: {:?}", h.manifest.extra))
            }
            Ok(Provenance::Release { .. }) => Ok(()),
            _ if signed => Err("did not take the statement the release key signed".into()),
            Err(e) if e.is_empty() => Err("refused without a message".into()),
            _ => Ok(()),
        }
    });
}
