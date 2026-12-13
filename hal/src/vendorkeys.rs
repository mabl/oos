// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later
//! The keys of `vendor.bin`. On the DHO800/DHO900 they are found at run time in the stock software of the unit itself,
//! and this source holds none; a candidate counts only if the unit's own file decodes with it: checksum for the outer
//! key, a known model name for the inner one. What was found is kept on the data partition of the unit, so later starts
//! need no search. On the MHO900 the outer key is derived from the unit's own FPGA DNA (stored by the stock software
//! in `cal_tmp_hex.log`) at every start, nothing is kept and the stock software is not searched; the inner key is a
//! constant of the stock firmware, the same on every unit. No key of a unit is in this source either.

use crate::model::{self, Keys};

/// Where the stock software is: its application package.
const STOCK_FILES: [&str; 1] = ["/rigol/app/Sparrow.apk"];
const KEEP: &str = "/oos/vendor.keys";

/// Where the stock software keeps its copy of the FPGA's DNA (the MHO900). `OOS_DNA_LOG` names another file, for a
/// host that decodes a copy and for the tests.
#[cfg(oos_board = "mho")]
const DNA_LOG: &str = "/rigol/data/cal_tmp_hex.log";
/// The key over the DNA log: a fixed constant of the stock firmware, the same on every unit.
#[cfg(oos_board = "mho")]
const DNA_LOG_KEY: [u32; 4] = [0xe930_bc12, 0x7edc_358a, 0xef54_76ca, 0x18de_fc56];
/// The DNA log: three characters for each bit of the 57-bit DNA, padded to 172 bytes.
#[cfg(oos_board = "mho")]
const DNA_LOG_SIZE: usize = 172;
/// The FPGA's DNA has 57 bits, the mask the stock driver applies when it reads it.
#[cfg(oos_board = "mho")]
const DNA_BITS: usize = 57;
#[cfg(oos_board = "mho")]
const DNA_MASK: u64 = (1 << DNA_BITS) - 1;
/// The key over each item of the file: a constant of the stock firmware, the same on every unit.
#[cfg(oos_board = "mho")]
const ITEM_KEY: [u32; 4] = [0x0392_0001, 0x0841_0841, 0x18c3_2104, 0x3186_39c7];

fn word(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
}

fn wide(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..)?.first_chunk().copied().map(u64::from_le_bytes)
}

fn half(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|c| u16::from_le_bytes([c[0], c[1]]))
}

/// One loaded part of an image: its address, place in the file, size, and whether it runs.
#[derive(Clone, Copy, Debug)]
struct Seg {
    addr: u64,
    off: usize,
    size: usize,
}

/// The loadable parts of the 64-bit ELF image at `at` of `b`, file offsets from the start of `b`.
fn segments(b: &[u8], at: usize) -> Option<Vec<Seg>> {
    if b.get(at..at + 5)? != b"\x7fELF\x02" {
        return None;
    }
    let (ph, n, size) = (wide(b, at + 32)? as usize, half(b, at + 56)? as usize, half(b, at + 54)? as usize);
    let mut v = Vec::new();
    for i in 0..n {
        let o = at.checked_add(ph)?.checked_add(i.checked_mul(size)?)?;
        if word(b, o)? == 1 {
            // a part that does not lie inside the bytes at hand is cut to them: anything else is no image of ours
            let off = at.checked_add(usize::try_from(wide(b, o + 8)?).ok()?)?;
            let size = usize::try_from(wide(b, o + 32)?).ok()?.min(b.len().saturating_sub(off));
            if size > 0 {
                v.push(Seg { addr: wide(b, o + 16)?, off, size });
            }
        }
    }
    (!v.is_empty()).then_some(v)
}

/// Starts of the ELF images in `b`: the file itself or one stored uncompressed in a package, at any offset.
fn images(b: &[u8]) -> Vec<usize> {
    (0..b.len().saturating_sub(64)).filter(|&o| b[o] == 0x7f && segments(b, o).is_some()).collect()
}

fn key_at(b: &[u8], o: usize) -> Option<[u32; 4]> {
    Some([word(b, o)?, word(b, o + 4)?, word(b, o + 8)?, word(b, o + 12)?])
}

/// The outer key: 16 bytes of data that open the file. The last part of an image is searched first, that is where it is.
fn file_key(b: &[u8], segs: &[Seg], vendor: &[u8]) -> Option<([u32; 4], Vec<u8>)> {
    for s in segs.iter().rev() {
        for o in (s.off..(s.off + s.size).saturating_sub(16)).step_by(4) {
            let k = key_at(b, o)?;
            if k == [0; 4] {
                continue;
            }
            if let Some(p) = model::vendor_payload(vendor, &k) {
                return Some((k, p));
            }
        }
    }
    None
}

/// `w` a 32-bit constant in two moves to one register, at `o`: (value, register).
fn constant(b: &[u8], o: usize) -> Option<(u32, u32)> {
    let (a, c) = (word(b, o)?, word(b, o + 4)?);
    let lo_ok = a & 0xffe0_0000 == 0x5280_0000;
    let hi_ok = c & 0xffe0_0000 == 0x72a0_0000 && a & 31 == c & 31;
    (lo_ok && hi_ok).then_some((a >> 5 & 0xffff | (c >> 5 & 0xffff) << 16, a & 31))
}

/// Candidates of the inner key in the code: 8 bytes loaded from data, then two 32-bit constants.
fn item_keys(b: &[u8], segs: &[Seg]) -> Vec<[u32; 4]> {
    let mut found = Vec::new();
    for s in segs {
        found.extend((s.off..(s.off + s.size).saturating_sub(32)).step_by(4).filter_map(|o| {
            let (page, load) = (word(b, o)?, word(b, o + 4)?);
            // page address to a register, then a 64-bit load through it into a SIMD register
            if page & 0x9f00_0000 != 0x9000_0000 || load & 0xffc0_0000 != 0xfd40_0000 || load >> 5 & 31 != page & 31 {
                return None;
            }
            let (k2, _) = constant(b, o + 8)?;
            let k3 = (1..=3).find_map(|i| constant(b, o + 12 + 4 * i))?.0;
            let pc = s.addr.wrapping_add((o - s.off) as u64);
            let imm = ((page >> 5 & 0x7ffff) << 2 | page >> 29 & 3) as i64;
            let imm = (imm << 43) >> 31; // sign extended, in pages
            let at = (pc & !0xfff).wrapping_add(imm as u64).wrapping_add(((load >> 10 & 0xfff) * 8) as u64);
            let seg = segs.iter().find(|x| (x.addr..x.addr.saturating_add(x.size as u64)).contains(&at))?;
            let f = seg.off.checked_add(usize::try_from(at - seg.addr).ok()?)?;
            Some([word(b, f)?, word(b, f + 4)?, k2, k3])
        }));
    }
    found
}

/// What a search for the keys went through, for the warning when it found nothing.
#[derive(Debug, Default)]
struct Report {
    /// stock files read
    files: usize,
    /// programs (ELF images) looked at, of them unpacked from a package
    images: usize,
    packed: usize,
    /// programs with the code pattern of the inner key, and with an outer key that opens the file
    pattern: usize,
    outer: usize,
}

impl Report {
    fn text(&self) -> String {
        format!(
            "{} stock files read, {} programs ({} unpacked), inner-key pattern in {}, outer key in {}",
            self.files, self.images, self.packed, self.pattern, self.outer
        )
    }
}

/// Searches the bytes of a stock file for the keys of `vendor`.
pub fn find(b: &[u8], vendor: &[u8]) -> Option<Keys> {
    search(b, vendor, &mut Report::default())
}

fn search(b: &[u8], vendor: &[u8], r: &mut Report) -> Option<Keys> {
    let mut all = images(b);
    r.images += all.len();
    all.sort_by_key(|&o| std::cmp::Reverse(segments(b, o).map_or(0, |s| s.iter().map(|x| x.size).sum::<usize>())));
    all.iter().find_map(|&at| {
        let segs = segments(b, at)?;
        // the code pattern is cheap to look for, the outer key is not: an image without the pattern is passed over
        let items = item_keys(b, &segs);
        if items.is_empty() {
            return None;
        }
        r.pattern += 1;
        let (file, payload) = file_key(b, &segs, vendor)?;
        r.outer += 1;
        items.into_iter().find(|item| model::item_key_fits(&payload, item)).map(|item| Keys { file, item })
    })
}

/// At most this much of one packed library is unpacked.
const PACKED_MAX: usize = 256 << 20;

/// The shared libraries a package (zip) keeps compressed with deflate: a package that its system unpacks at install
/// time stores its native code that way, where `images` cannot see it. Zip local headers: signature `PK 3 4`, method
/// at 8, name length at 26, extra length at 28, name at 30, then the data.
fn packed_libs(b: &[u8]) -> Vec<Vec<u8>> {
    let mut libs = Vec::new();
    let mut o = 0;
    while let Some(p) = b.get(o..).and_then(|t| t.windows(4).position(|w| w == b"PK\x03\x04")) {
        let at = o + p;
        o = at + 4;
        let (Some(method), Some(n), Some(x)) = (half(b, at + 8), half(b, at + 26), half(b, at + 28)) else { break };
        let data = at + 30 + n as usize + x as usize;
        let Some(name) = b.get(at + 30..at + 30 + n as usize) else { break };
        if method == 8 && name.ends_with(b".so") {
            if let Some(Ok((lib, used))) = b.get(data..).map(|d| crate::update::inflate::inflate(d, PACKED_MAX)) {
                libs.push(lib);
                o = data + used;
            }
        }
    }
    libs
}

/// Searches a stock file: the programs stored in it as they are, then those packed in it.
fn search_file(b: &[u8], vendor: &[u8], r: &mut Report) -> Option<Keys> {
    r.files += 1;
    search(b, vendor, r).or_else(|| {
        packed_libs(b).iter().find_map(|lib| {
            r.packed += 1;
            search(lib, vendor, r)
        })
    })
}

fn parse(s: &str) -> Option<Keys> {
    let w: Vec<u32> = s.split_whitespace().filter_map(|x| u32::from_str_radix(x, 16).ok()).collect();
    (w.len() == 8).then(|| Keys { file: [w[0], w[1], w[2], w[3]], item: [w[4], w[5], w[6], w[7]] })
}

fn text(k: &Keys) -> String {
    k.file.iter().chain(k.item.iter()).map(|w| format!("{:08x}", w)).collect::<Vec<_>>().join(" ") + "\n"
}

fn stock_files() -> Vec<String> {
    std::env::var("OOS_STOCK_FILE").ok().into_iter().chain(STOCK_FILES.iter().map(|s| s.to_string())).collect()
}

/// The way of searching: a new one searches again where an older one found nothing (2: also the packed libraries).
const SEARCH: u32 = 2;

/// What a search depends on: the way of searching, the vendor file and the size and time of each stock file. A search
/// that found nothing is kept with it, so that it runs again only when one of them changed.
fn inputs(vendor: &[u8]) -> String {
    let mut s = format!("s{} {:08x}", SEARCH, crate::crc32(vendor));
    for p in stock_files() {
        if let Ok(m) = std::fs::metadata(&p) {
            let t =
                m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            s.push_str(&format!(" {}:{}", m.len(), t));
        }
    }
    s
}

/// The DNA in the plaintext of a DNA log: character `3*i` is bit `i` as `'0'` or `'1'`, for the 57 bits.
#[cfg(oos_board = "mho")]
pub(crate) fn dna_from_log(log: &[u8]) -> Result<u64, String> {
    if log.len() != DNA_LOG_SIZE {
        return Err(format!("{} bytes, not the {} of a DNA log", log.len(), DNA_LOG_SIZE));
    }
    let mut w: Vec<u32> = log.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
    model::xxtea_decode(&mut w, &DNA_LOG_KEY);
    let plain: Vec<u8> = w.iter().flat_map(|x| x.to_le_bytes()).collect();
    let mut dna = 0u64;
    for i in 0..DNA_BITS {
        match plain[3 * i] {
            b'0' => {}
            b'1' => dna |= 1 << i,
            _ => return Err(format!("byte {} of its plaintext is not '0' or '1': not a DNA log", 3 * i)),
        }
    }
    Ok(dna)
}

/// The outer key from the DNA, as the stock software derives it.
#[cfg(oos_board = "mho")]
fn dna_key(dna: u64) -> [u32; 4] {
    let lo = dna as u32;
    [lo, (dna ^ (dna >> 1)) as u32, lo, (dna >> 32) as u32]
}

/// The DNA values the stock loader tries in order when the file's checksum does not match: the stored one, with bit
/// 56 cleared, shifted right by one, and rotated left by one through bit 56.
#[cfg(oos_board = "mho")]
fn dna_variants(dna: u64) -> [u64; 4] {
    let dna = dna & DNA_MASK;
    let no56 = dna & !(1 << 56);
    [dna, no56, dna >> 1, no56 << 1 | dna >> 56 & 1]
}

/// The MHO900's vendor file decoded with the DNA of the log `log` (its bytes as read): the stored DNA first, then the
/// three variants the stock loader tries; the first whose checksum matches is the unit's, and then the whole file must
/// be sound (`model::vendor_payload_strict`, `model::items_strict`): a fault there is reported, no other DNA is tried
/// and nothing of the file is taken. No error names the DNA or a key.
#[cfg(oos_board = "mho")]
pub(crate) fn decode_with_dna_log(vendor: &[u8], log: &[u8]) -> Result<model::Vendor, String> {
    let dna = dna_from_log(log)?;
    if vendor.len() < 8 || !vendor.len().is_multiple_of(4) {
        return Err(format!("the vendor file is {} bytes, not whole words of at least two", vendor.len()));
    }
    for (i, v) in dna_variants(dna).into_iter().enumerate() {
        let which = match i {
            0 => "the stored DNA".to_string(),
            _ => format!("variant {} of the stored DNA", i),
        };
        let opened = |e: String| format!("the vendor file opens with {}, but {}", which, e);
        let Some(payload) = model::vendor_payload_strict(vendor, &dna_key(v)).map_err(opened)? else { continue };
        return model::items_strict(&payload, &ITEM_KEY).map_err(opened);
    }
    Err("the vendor file's checksum matches neither the stored DNA nor the three variants the stock loader tries: \
         the file belongs to another unit, or to another firmware"
        .into())
}

/// The MHO900's vendor file decoded with the DNA log at `path`. At most one byte more than a log is read, so a larger
/// file is refused without reading it whole.
#[cfg(oos_board = "mho")]
pub(crate) fn decode_at(vendor: &[u8], path: &str) -> Result<model::Vendor, String> {
    use std::io::Read;
    let mut log = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(DNA_LOG_SIZE as u64 + 1).read_to_end(&mut log))
        .map_err(|e| format!("{}: the DNA log cannot be read: {}", path, e))?;
    decode_with_dna_log(vendor, &log).map_err(|e| format!("{}: {}", path, e))
}

/// The MHO900's vendor file decoded with the unit's own DNA log (`OOS_DNA_LOG` names another, for a host that decodes
/// a copy). Neither the keep file nor the stock software is consulted: the keys follow from the log alone.
#[cfg(oos_board = "mho")]
pub fn decode_own(vendor: &[u8]) -> Result<model::Vendor, String> {
    let path = std::env::var("OOS_DNA_LOG").unwrap_or_else(|_| DNA_LOG.to_string());
    decode_at(vendor, &path)
}

/// What `OOS_DNA_LOG` substitutes for the unit's own DNA log, when it is set to another file (`model::Platform`).
#[cfg(oos_board = "mho")]
pub fn dna_log_substitute() -> Option<String> {
    let set = std::env::var_os("OOS_DNA_LOG")?;
    (set != DNA_LOG).then(|| format!("the DNA log from {} (OOS_DNA_LOG), not {}", set.to_string_lossy(), DNA_LOG))
}

/// Builders of the MHO900's files for the tests: a DNA log, a record, an outer layer around any payload.
#[cfg(all(test, oos_board = "mho"))]
pub(crate) mod build {
    use super::*;

    /// `b` after XXTEA with `k`.
    pub(crate) fn encrypt(b: &[u8], k: &[u32; 4]) -> Vec<u8> {
        let mut w: Vec<u32> = b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
        model::xxtea_encode(&mut w, k);
        w.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// The 172 bytes of a DNA log before its XXTEA layer: bit `i` at character `3*i`, the rest filler.
    pub(crate) fn log_plain(dna: u64) -> Vec<u8> {
        let mut p = vec![b'A'; DNA_LOG_SIZE];
        for i in 0..DNA_BITS {
            p[3 * i] = if dna >> i & 1 == 1 { b'1' } else { b'0' };
        }
        p
    }

    /// The encrypted DNA log of `dna`.
    pub(crate) fn log(dna: u64) -> Vec<u8> {
        encrypt(&log_plain(dna), &DNA_LOG_KEY)
    }

    /// The value of a record holding `s` (the bytes as given), under the item key.
    pub(crate) fn value(s: &[u8]) -> Vec<u8> {
        let mut data = s.to_vec();
        data.resize(s.len().div_ceil(4).max(2) * 4, 0);
        let enc = encrypt(&data, &ITEM_KEY);
        let mut signed = (s.len() as u32).to_le_bytes().to_vec();
        signed.extend_from_slice(&enc);
        let mut v = crate::crc32(&signed).to_le_bytes().to_vec();
        v.extend_from_slice(&(enc.len() as u32).to_le_bytes());
        v.extend_from_slice(&signed);
        v
    }

    /// A record: ID length, the ID (padded to `id_len`), value length, value.
    pub(crate) fn record(id_len: u32, id: u32, value: &[u8]) -> Vec<u8> {
        let mut r = id_len.to_le_bytes().to_vec();
        let mut ide = id.to_le_bytes().to_vec();
        ide.resize(id_len.max(4) as usize, 0);
        r.extend_from_slice(&ide[..id_len as usize]);
        r.extend_from_slice(&(value.len() as u32).to_le_bytes());
        r.extend_from_slice(value);
        r
    }

    /// The records of `items` with 4-byte IDs.
    pub(crate) fn payload(items: &[(u32, &str)]) -> Vec<u8> {
        items.iter().flat_map(|&(id, s)| record(4, id, &value(s.as_bytes()))).collect()
    }

    /// The outer layer around `payload` under the key of `dna`: checksum, length, payload, then `pad` (ASCII '0' to
    /// the word when `None`); the whole must be whole words.
    pub(crate) fn seal(payload: &[u8], dna: u64, pad: Option<&[u8]>) -> Vec<u8> {
        let mut f = crate::crc32(payload).to_le_bytes().to_vec();
        f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        f.extend_from_slice(payload);
        match pad {
            Some(p) => f.extend_from_slice(p),
            None => f.resize(f.len().div_ceil(4) * 4, b'0'),
        }
        encrypt(&f, &dna_key(dna))
    }

    /// A sound vendor file of `items` under `dna`.
    pub(crate) fn vendor(items: &[(u32, &str)], dna: u64) -> Vec<u8> {
        seal(&payload(items), dna, None)
    }
}

/// The keys for `vendor`: those kept on this unit, else from its stock software; what was searched if neither opens
/// the file.
pub fn for_file(vendor: &[u8]) -> Result<Keys, String> {
    let fits = |k: &Keys| model::vendor_payload(vendor, &k.file).is_some_and(|p| model::item_key_fits(&p, &k.item));
    let kept = std::fs::read_to_string(KEEP).unwrap_or_default();
    let (first, why) = kept.split_once('\n').unwrap_or((kept.as_str(), ""));
    if let Some(k) = parse(first).filter(fits) {
        return Ok(k);
    }
    let sig = inputs(vendor);
    if first.trim() == format!("none {}", sig) {
        return Err(why.trim().trim_start_matches("# ").to_string());
    }
    let mut r = Report::default();
    let found = stock_files().iter().find_map(|p| std::fs::read(p).ok().and_then(|b| search_file(&b, vendor, &mut r)));
    match found {
        Some(k) => {
            keep(&text(&k));
            Ok(k)
        }
        None => {
            keep(&format!("none {}\n# {}\n", sig, r.text()));
            Err(r.text())
        }
    }
}

/// Best effort: without it the next start searches again.
fn keep(line: &str) {
    use crate::fsutil::{write_atomic, DirSync, Opts};
    let _ = write_atomic(
        KEEP.as_ref(),
        line.as_bytes(),
        &Opts { mode: Some(0o600), dir_sync: DirSync::Skip, ..Default::default() },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{encode_vendor_with, TEST_KEYS};

    /// A small ELF image with the keys of the tests at their usual places: code in the first part, data in the second.
    fn image() -> Vec<u8> {
        let k = TEST_KEYS;
        let (code, data, size) = (0x1000usize, 0x2000usize, 0x1000usize);
        let mut b = vec![0u8; data + size];
        b[..5].copy_from_slice(b"\x7fELF\x02");
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&2u16.to_le_bytes());
        for (i, off) in [code, data].iter().enumerate() {
            let o = 64 + i * 56;
            b[o..o + 4].copy_from_slice(&1u32.to_le_bytes());
            b[o + 8..o + 16].copy_from_slice(&(*off as u64).to_le_bytes());
            b[o + 16..o + 24].copy_from_slice(&(*off as u64).to_le_bytes());
            b[o + 32..o + 40].copy_from_slice(&(size as u64).to_le_bytes());
        }
        let put = |b: &mut Vec<u8>, o: usize, w: u32| b[o..o + 4].copy_from_slice(&w.to_le_bytes());
        // the inner key: first half in the data, second half in the code
        let at = data + 0x100;
        put(&mut b, at, k.item[0]);
        put(&mut b, at + 4, k.item[1]);
        let c = code + 0x40;
        let page = 1u32; // the data page, one on from the code page
        put(&mut b, c, 0x9000_0009 | (page & 3) << 29 | (page >> 2) << 5);
        put(&mut b, c + 4, 0xfd40_0000 | (0x100 / 8) << 10 | 9 << 5);
        let mv = |v: u32, r: u32| (0x5280_0000 | (v & 0xffff) << 5 | r, 0x72a0_0000 | (v >> 16) << 5 | r);
        let (a, d) = mv(k.item[2], 9);
        put(&mut b, c + 8, a);
        put(&mut b, c + 12, d);
        put(&mut b, c + 16, 0xb900_0909); // a store between the constants
        let (a, d) = mv(k.item[3], 9);
        put(&mut b, c + 20, a);
        put(&mut b, c + 24, d);
        // the outer key
        for (i, w) in k.file.iter().enumerate() {
            put(&mut b, data + 0x200 + 4 * i, *w);
        }
        b
    }

    #[test]
    #[cfg(oos_board = "dho")]
    fn finds_both_keys_in_an_image() {
        let v = encode_vendor_with(&[(5, "DHO924S"), (7, "DHO9X1")], &TEST_KEYS);
        assert_eq!(find(&image(), &v), Some(TEST_KEYS));
    }

    #[test]
    #[cfg(oos_board = "dho")]
    fn finds_an_image_stored_in_a_package() {
        let v = encode_vendor_with(&[(5, "DHO924S")], &TEST_KEYS);
        let mut b = vec![0x50u8; 0x3000];
        b.extend(image());
        b.extend(vec![0u8; 100]);
        assert_eq!(find(&b, &v), Some(TEST_KEYS));
    }

    #[test]
    #[cfg(oos_board = "dho")]
    fn finds_an_image_packed_in_a_package() {
        let v = encode_vendor_with(&[(5, "DHO924S")], &TEST_KEYS);
        let img = image();
        // deflate in two stored blocks, the first cut inside the ELF signature: the image is not there as it is
        let mut d = Vec::new();
        for (last, c) in [(0u8, &img[..2]), (1, &img[2..])] {
            d.push(last);
            d.extend((c.len() as u16).to_le_bytes());
            d.extend((!(c.len() as u16)).to_le_bytes());
            d.extend(c);
        }
        let name = b"lib/arm64-v8a/libstock.so";
        let mut zip = vec![0x50u8; 64];
        zip.extend(b"PK\x03\x04");
        zip.extend([20, 0, 0, 0, 8, 0]);
        zip.extend([0u8; 16]);
        zip.extend((name.len() as u16).to_le_bytes());
        zip.extend([0, 0]);
        zip.extend(name);
        zip.extend(d);
        assert_eq!(find(&zip, &v), None);
        let mut r = Report::default();
        assert_eq!(search_file(&zip, &v, &mut r), Some(TEST_KEYS));
        assert_eq!((r.files, r.packed, r.pattern, r.outer), (1, 1, 1, 1));
    }

    #[test]
    fn keys_that_do_not_open_the_file_are_not_taken() {
        let other = Keys { file: [1, 2, 3, 4], item: [5, 6, 7, 8] };
        let v = encode_vendor_with(&[(5, "DHO924S")], &other);
        assert_eq!(find(&image(), &v), None);
        assert_eq!(find(&[0u8; 100], &v), None);
    }

    #[test]
    #[cfg(oos_board = "dho")]
    fn bogus_headers_are_passed_over() {
        let mut b = image();
        // a second "image" whose part claims an offset and size far beyond the bytes
        let at = b.len();
        b.extend(vec![0u8; 256]);
        b[at..at + 5].copy_from_slice(b"\x7fELF\x02");
        b[at + 32..at + 40].copy_from_slice(&64u64.to_le_bytes());
        b[at + 54..at + 56].copy_from_slice(&56u16.to_le_bytes());
        b[at + 56..at + 58].copy_from_slice(&1u16.to_le_bytes());
        b[at + 64..at + 68].copy_from_slice(&1u32.to_le_bytes());
        b[at + 72..at + 80].copy_from_slice(&u64::MAX.to_le_bytes());
        b[at + 96..at + 104].copy_from_slice(&u64::MAX.to_le_bytes());
        let v = encode_vendor_with(&[(5, "DHO924S")], &TEST_KEYS);
        assert_eq!(find(&b, &v), Some(TEST_KEYS));
    }

    #[test]
    fn kept_keys_read_back() {
        assert_eq!(parse(&text(&TEST_KEYS)), Some(TEST_KEYS));
        assert_eq!(parse("1 2 3"), None);
    }

    /// A DNA of the tests (made up).
    #[cfg(oos_board = "mho")]
    const DNA: u64 = 0x0123_4567_89ab_cdef & DNA_MASK;

    #[cfg(oos_board = "mho")]
    const IDENTITY: [(u32, &str); 3] = [(5, "MHO984"), (7, "MHO9A000000000"), (9, "02:00:00:00:00:01")];

    /// The unit's DNA log opens its own file, and its records name model, serial and MAC.
    #[test]
    #[cfg(oos_board = "mho")]
    fn the_dna_opens_the_vendor_file_of_its_unit() {
        assert_eq!(dna_key(0x0123_4567_89ab_cdef), [0x89ab_cdef, 0x4d7e_2b18, 0x89ab_cdef, 0x0123_4567]);
        assert_eq!(dna_from_log(&build::log(DNA)), Ok(DNA));
        let d = decode_with_dna_log(&build::vendor(&IDENTITY, DNA), &build::log(DNA)).unwrap();
        assert_eq!(
            (d.model.as_deref(), d.serial.as_deref(), d.mac.as_deref()),
            (Some("MHO984"), Some("MHO9A000000000"), Some("02:00:00:00:00:01"))
        );
        // an unknown record is read the same way and kept
        let d = decode_with_dna_log(&build::vendor(&[(5, "MHO984"), (42, "other")], DNA), &build::log(DNA)).unwrap();
        assert_eq!(d.items, vec![(5, "MHO984".to_string()), (42, "other".to_string())]);
    }

    /// Each of the three variants the stock loader tries opens the file keyed for it, in the stock order.
    #[test]
    #[cfg(oos_board = "mho")]
    fn the_three_variants_the_stock_loader_tries_are_found() {
        let vs = dna_variants(0x0123_4567_89ab_cdef);
        assert_eq!(vs, [0x0123_4567_89ab_cdef, 0x0023_4567_89ab_cdef, 0x0091_a2b3_c4d5_e6f7, 0x0046_8acf_1357_9bdf]);
        for v in vs {
            let d = decode_with_dna_log(&build::vendor(&IDENTITY, v), &build::log(vs[0])).unwrap();
            assert_eq!(d.model.as_deref(), Some("MHO984"), "DNA variant {v:014x}");
        }
    }

    /// The DNA has 57 bits: the stock driver's mask, and no more in the log.
    #[test]
    #[cfg(oos_board = "mho")]
    fn the_dna_has_57_bits() {
        assert_eq!(DNA_MASK, 0x01ff_ffff_ffff_ffff);
        assert_eq!(dna_variants(u64::MAX), dna_variants(DNA_MASK));
        assert_eq!(dna_from_log(&build::log(DNA_MASK)), Ok(DNA_MASK));
    }

    /// Every fault of the DNA log is named, and none names the DNA.
    #[test]
    #[cfg(oos_board = "mho")]
    fn every_fault_of_the_dna_log_is_named() {
        let v = build::vendor(&IDENTITY, DNA);
        let log = build::log(DNA);
        let e = decode_with_dna_log(&v, &log[..DNA_LOG_SIZE - 1]).unwrap_err();
        assert!(e.contains("171 bytes, not the 172"), "{e}");
        let mut long = log.clone();
        long.extend_from_slice(&[0; 4]);
        assert!(decode_with_dna_log(&v, &long).unwrap_err().contains("176 bytes, not the 172"));
        let mut plain = build::log_plain(DNA);
        plain[3] = b'x';
        let e = decode_with_dna_log(&v, &build::encrypt(&plain, &DNA_LOG_KEY)).unwrap_err();
        assert!(e.contains("byte 3 of its plaintext is not '0' or '1'"), "{e}");
        let e = decode_with_dna_log(&v, &build::log(DNA ^ 0x10)).unwrap_err();
        assert!(e.contains("matches neither the stored DNA nor the three variants"), "{e}");
        for e in [e, decode_with_dna_log(&v, &build::log(DNA ^ 0x10)).unwrap_err()] {
            assert!(!e.contains("0123") && !e.contains("89ab"), "the DNA in an error: {e}");
        }
    }

    /// The log is read from its path, at most one byte more than a log; a missing log is named with its path.
    #[test]
    #[cfg(oos_board = "mho")]
    fn the_log_is_read_from_its_path() {
        let dir = std::env::temp_dir().join(format!("oos-dna-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cal_tmp_hex.log");
        let path_s = path.to_string_lossy().into_owned();
        let v = build::vendor(&IDENTITY, DNA);
        let _ = std::fs::remove_file(&path);
        let e = decode_at(&v, &path_s).unwrap_err();
        assert!(e.starts_with(&path_s) && e.contains("the DNA log cannot be read"), "{e}");
        std::fs::write(&path, build::log(DNA)).unwrap();
        assert_eq!(decode_at(&v, &path_s).unwrap().serial.as_deref(), Some("MHO9A000000000"));
        let mut big = build::log(DNA);
        big.resize(1 << 20, 0);
        std::fs::write(&path, &big).unwrap();
        let e = decode_at(&v, &path_s).unwrap_err();
        assert!(e.contains("173 bytes, not the 172"), "read at most one byte more: {e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole file must be sound once a DNA opens it: a fault in any record or around the payload refuses all of
    /// it, with no other DNA tried and no partial identity.
    #[test]
    #[cfg(oos_board = "mho")]
    fn a_fault_anywhere_refuses_the_whole_file() {
        let log = build::log(DNA);
        let good = build::payload(&IDENTITY);
        let refused = |f: Vec<u8>, what: &str| {
            let e = decode_with_dna_log(&f, &log).unwrap_err();
            assert!(e.contains("opens with the stored DNA") && e.contains(what), "{what}: {e}");
        };
        // a sound model followed by a record whose checksum is wrong
        let mut bad_serial = build::value(b"MHO9A000000000");
        *bad_serial.last_mut().unwrap() ^= 1;
        let mut p = build::payload(&IDENTITY[..1]);
        p.extend(build::record(4, 7, &bad_serial));
        refused(build::seal(&p, DNA, None), "record 7: its checksum does not match");
        // the same ID twice
        let mut p = good.clone();
        p.extend(build::payload(&IDENTITY[..1]));
        refused(build::seal(&p, DNA, None), "record 5 a second time");
        // an ID field shorter than an ID
        let mut p = good.clone();
        p.extend(build::record(2, 11, &build::value(b"x")));
        refused(build::seal(&p, DNA, None), "ID field of 2 bytes");
        // a record cut short
        refused(build::seal(&good[..good.len() - 3], DNA, None), "record 9");
        // text that is not UTF-8
        let mut p = good.clone();
        p.extend(build::record(4, 11, &build::value(&[0xff, 0xfe])));
        refused(build::seal(&p, DNA, None), "record 11: its text is not UTF-8");
        // a value whose cipher text is less than two words, or not whole words
        let mut short = build::value(b"MHO984");
        short[4..8].copy_from_slice(&4u32.to_le_bytes());
        let mut p = build::payload(&IDENTITY[..1]);
        p.extend(build::record(4, 7, &short));
        refused(build::seal(&p, DNA, None), "record 7: 4 bytes of cipher text");
        // the padding: not ASCII '0', a word too many
        let mut p = good.clone();
        p.push(0);
        let n = (4 - (8 + p.len()) % 4) % 4;
        refused(build::seal(&p, DNA, Some(&vec![b'1'; n])), "padding");
        refused(build::seal(&good, DNA, Some(b"0000")), "4 bytes after a payload");
        // with an extended ID field (more than 4 bytes) the first four are the ID
        let mut p = build::record(8, 5, &build::value(b"MHO984"));
        p.extend(build::payload(&IDENTITY[1..]));
        let d = decode_with_dna_log(&build::seal(&p, DNA, None), &log).unwrap();
        assert_eq!(d.model.as_deref(), Some("MHO984"));
        // a model outside the table is the file's: decoded, and left to the platform to judge
        let d = decode_with_dna_log(&build::vendor(&[(5, "XYZ1")], DNA), &log).unwrap();
        assert_eq!(d.model.as_deref(), Some("XYZ1"));
    }

    /// The real thing, when the environment names a stock file and the unit's vendor file (not distributed).
    #[test]
    fn stock_file_of_the_environment() {
        let (Ok(lib), Ok(ven)) = (std::env::var("OOS_TEST_STOCK"), std::env::var("OOS_TEST_VENDOR")) else { return };
        let (b, v) = (std::fs::read(lib).unwrap(), std::fs::read(ven).unwrap());
        let t = std::time::Instant::now();
        let k = find(&b, &v).expect("keys in the stock file");
        eprintln!("found in {:?}", t.elapsed());
        assert!(model::decode_vendor_with(&v, &k).unwrap().model.is_some_and(|m| model::lookup(&m).is_some()));
    }
}
