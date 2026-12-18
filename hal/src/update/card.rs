// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The boot card as the update sees it: the stock PARM layout, the two image regions and the boot magic. The numbers come
//! from the board description (`crate::target`); on the DHO800/DHO900:
//!
//! | LBA | sectors | region |
//! |---:|---:|---|
//! | 122880 | 1 | first sector of `boot`: magic `KRNL` (stock boots) or `OOSK` (the loader falls back to `recovery`) |
//! | 188416 | 0x20000 (64 MiB) | `recovery`: the running OOS image |
//! | 319488 | 0x10000 (32 MiB) | start of `backup`: copy of the stock `boot` image (the loader's last fallback), never written here |
//! | 385024 | 0x20000 (64 MiB) | `backup` + 32 MiB: previous OOS image or signed kexec candidate (rollback slot) |
//! | 516096 | 0x8000 (16 MiB) | end of `backup`: the OOS data partition /oos, never written here |
//!
//! Every write goes through `write_checked`: named byte ranges, a fresh stock-layout check, sync, cache eviction
//! and readback. `write_image` pads images to whole sectors; boot selection writes exactly four bytes through
//! Linux's buffered block device. Host raw readers use `boot/cardio.py` with whole-sector read-modify-write.
//!
//! A card of our own with U-Boot (`Backend::Uboot`, the image's board file says `OOS_BOOT_BACKEND=uboot`) has a GPT
//! instead of the stock partition table, and `write_checked` checks the GPT in place of the stock layout. Its
//! partitions `oos-image` and `oos-rollback` lie where `recovery` and the rollback slot lie on the stock card, so the
//! regions above stay; there is no boot magic: U-Boot always starts `oos-image` and falls back to `oos-rollback` by
//! itself.
//!
//! An image's kernel is an arm64 `Image`, or an x86_64 `bzImage` for a virtual machine laid out like such a card
//! (`KernelArch`). Only one of the kind the running image names (`OOS_KERNEL_ARCH` in its board file, arm64 when it
//! names none) is written to the card or kept there.

mod identity;

use super::hash::{hex, sha1, Sha256};
use crate::target::ACTIVE;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const SECTOR: u64 = 512;
pub const PARM_LBA: u64 = ACTIVE.layout.parm_lba;
pub const BOOT_LBA: u64 = ACTIVE.layout.boot_lba;
pub const RECOVERY_LBA: u64 = ACTIVE.layout.recovery_lba;
pub const BACKUP_LBA: u64 = ACTIVE.layout.backup_lba;
pub const SLOT_LBA: u64 = ACTIVE.layout.slot_lba;
pub const IMAGE_SECTORS: u64 = ACTIVE.layout.image_sectors;
pub const OOSDATA_LBA: u64 = ACTIVE.layout.oosdata_lba;
pub const IMAGE_MAX: usize = (IMAGE_SECTORS * SECTOR) as usize;

const _: () = assert!(SLOT_LBA + IMAGE_SECTORS == OOSDATA_LBA);
const _: () = assert!(RECOVERY_LBA + IMAGE_SECTORS <= BACKUP_LBA);

/// Absolute byte limits. No device path or protected partition is a writable area name.
pub fn check_range(area: &str, offset: u64, len: usize) -> Result<(), String> {
    let (start, size) = match area {
        "boot" => (BOOT_LBA * SECTOR, 4),
        "recovery" => (RECOVERY_LBA * SECTOR, IMAGE_MAX as u64),
        "rollback" => (SLOT_LBA * SECTOR, IMAGE_MAX as u64),
        "fallback" => (BACKUP_LBA * SECTOR, (SLOT_LBA - BACKUP_LBA) * SECTOR),
        _ => return Err(format!("protected storage area: {area}")),
    };
    let end = offset.checked_add(len as u64).ok_or("storage range overflow")?;
    if len == 0 || offset < start || end > start + size {
        return Err(format!("write outside {area}: offset {offset}, length {len}"));
    }
    Ok(())
}

/// How the card is started.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Backend {
    /// the stock Rockchip loader: the stock partition table, `recovery`, the boot magic in `boot`
    StockRecovery,
    /// our own U-Boot: a GPT with `oos-image` and `oos-rollback`, no boot magic
    Uboot,
}

/// The board file of the running image ($OOS_BOARD_FILE or /etc/oos-board), empty when there is none.
fn board_file() -> String {
    let path = std::env::var("OOS_BOARD_FILE").unwrap_or_else(|_| "/etc/oos-board".into());
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The last value of `key` in a board file (`KEY=value`, quotes taken off).
fn board_value<'a>(board_file: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{}=", key);
    board_file
        .lines()
        .filter_map(|l| l.trim().strip_prefix(prefix.as_str()))
        .next_back()
        .map(|v| v.trim().trim_matches('"'))
}

/// Part of the sysfs path of the boot card's controller: the running image's board file (`OOS_CARD_CONTROLLER`, as
/// `oos-oneshot` reads it), else the family's (`Target::card_controller`). An image for another machine of the family
/// (a test machine) names its own controller there.
pub fn card_controller() -> String {
    card_controller_of(&board_file())
}

pub fn card_controller_of(board_file: &str) -> String {
    board_value(board_file, "OOS_CARD_CONTROLLER")
        .filter(|v| !v.is_empty())
        .unwrap_or(ACTIVE.card_controller)
        .to_string()
}

/// The CPU an image's kernel is for, from the kernel's own header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KernelArch {
    /// an arm64 `Image`: magic `ARM\x64` at 0x38 (the scope)
    Arm64,
    /// an x86_64 `bzImage`: the boot protocol's `HdrS` at 0x202 and a 64-bit entry (`XLF_KERNEL_64`, bit 0 of
    /// `xloadflags` at 0x236): a virtual machine
    X86_64,
}

impl KernelArch {
    pub fn of(kernel: &[u8]) -> Option<KernelArch> {
        if kernel.get(0x38..0x3c) == Some(b"ARM\x64") {
            Some(KernelArch::Arm64)
        } else if kernel.get(0x202..0x206) == Some(b"HdrS") && kernel.get(0x236).is_some_and(|f| f & 1 != 0) {
            Some(KernelArch::X86_64)
        } else {
            None
        }
    }

    /// As the board file names it (`OOS_KERNEL_ARCH`).
    pub fn name(self) -> &'static str {
        match self {
            KernelArch::Arm64 => "arm64",
            KernelArch::X86_64 => "x86_64",
        }
    }

    /// The kernels the running image starts: its board file's `OOS_KERNEL_ARCH`; arm64 when the file or the key is
    /// missing (every image for the scope).
    pub fn of_board_file() -> KernelArch {
        KernelArch::parse(&board_file())
    }

    pub fn parse(board_file: &str) -> KernelArch {
        if board_value(board_file, "OOS_KERNEL_ARCH") == Some("x86_64") {
            KernelArch::X86_64
        } else {
            KernelArch::Arm64
        }
    }

    /// The image's kernel is of this kind.
    pub fn check(self, info: &ImageInfo) -> Result<(), String> {
        if info.arch != self {
            return Err(format!(
                "the image's kernel is for {}, this system starts {} kernels",
                info.arch.name(),
                self.name()
            ));
        }
        Ok(())
    }
}

impl Backend {
    /// From the board file of the running image (`OOS_BOOT_BACKEND`; $OOS_BOARD_FILE or /etc/oos-board); the stock
    /// loader when the file or the key is missing.
    pub fn of_board_file() -> Backend {
        Backend::parse(&board_file())
    }

    pub fn parse(board_file: &str) -> Backend {
        if board_value(board_file, "OOS_BOOT_BACKEND") == Some("uboot") {
            Backend::Uboot
        } else {
            Backend::StockRecovery
        }
    }

    /// The card holds the stock system next to OOS, and the boot magic chooses between them for the next power-on:
    /// the stock card. A card of our own holds OOS only, which U-Boot starts at every power-on.
    pub fn has_stock(self) -> bool {
        self == Backend::StockRecovery
    }

    pub const ALL: [Backend; 2] = [Backend::StockRecovery, Backend::Uboot];

    /// As the board file names it (`OOS_BOOT_BACKEND`), also `oos-update pack --backend`.
    pub fn name(self) -> &'static str {
        match self {
            Backend::StockRecovery => "stock-recovery",
            Backend::Uboot => "uboot",
        }
    }

    pub fn from_name(name: &str) -> Option<Backend> {
        Backend::ALL.into_iter().find(|b| b.name() == name)
    }

    /// For messages.
    pub fn describe(self) -> &'static str {
        match self {
            Backend::StockRecovery => "the stock loader (recovery of the stock card)",
            Backend::Uboot => "U-Boot (a card of our own)",
        }
    }

    /// What an update package for an image of the family `t` started this way names as its target. The stock loader
    /// keeps the family's target (`Target::update_target`, `<family>-recovery`), the one every package had before;
    /// U-Boot has `<family>-uboot`. An image of one does not start from the other (`check_startable`), so a package
    /// for one is refused on the other before anything is written.
    pub fn update_target(self, t: &crate::target::Target) -> String {
        match self {
            Backend::StockRecovery => t.update_target.to_string(),
            Backend::Uboot => {
                format!("{}-uboot", t.update_target.strip_suffix("-recovery").unwrap_or(t.update_target))
            }
        }
    }

    /// The image is one this way of starting takes, by its device tree section (`second`, `fdt::tree_of`): U-Boot takes
    /// a raw device tree only, the stock loader reads an RSCE container and would not find a raw tree. A check of the
    /// image beside the package's target, which says the same: a package that names the wrong target is refused too.
    /// A `second` that is neither is left to the stock loader, as before.
    pub fn check_startable(self, img: &[u8]) -> Result<(), String> {
        let (_, _, second) = super::kexec::parts(img)?;
        let raw = second.get(..4) == Some(&[0xd0, 0x0d, 0xfe, 0xed]);
        match self {
            Backend::StockRecovery if raw => Err("the image carries its device tree raw, as an image for U-Boot (a card of our own) does: the stock loader would not start it".into()),
            Backend::Uboot if !raw => Err("the image's device tree is not raw in its `second` section (an image for the stock loader?): U-Boot would not start it".into()),
            _ => Ok(()),
        }
    }
}

/// The GPT partitions of a card of our own, and the regions they must cover.
pub const GPT_IMAGE: &str = "oos-image";
pub const GPT_ROLLBACK: &str = "oos-rollback";

/// The places of the card OOS writes images to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Region {
    Recovery,
    Slot,
    /// start of `backup`: the stock copy the loader falls back to
    Fallback,
}

impl Region {
    fn area(self) -> &'static str {
        match self {
            Self::Recovery => "recovery",
            Self::Slot => "rollback",
            Self::Fallback => "fallback",
        }
    }
    pub fn lba(self) -> u64 {
        match self {
            Region::Recovery => RECOVERY_LBA,
            Region::Slot => SLOT_LBA,
            Region::Fallback => BACKUP_LBA,
        }
    }
    /// Size of the region in bytes.
    pub fn max(self) -> usize {
        match self {
            Region::Recovery | Region::Slot => IMAGE_MAX,
            Region::Fallback => ((SLOT_LBA - BACKUP_LBA) * SECTOR) as usize,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Region::Recovery => "recovery",
            Region::Slot => "rollback slot (backup + 32 MiB)",
            Region::Fallback => "stock copy (start of backup)",
        }
    }
}

/// What the header of an Android boot image (v0, as `boot/oos-bootimg.py` builds it) says.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageInfo {
    /// Bytes up to the end of the last section, page-padded.
    pub len: usize,
    pub name: String,
    /// The loader's id (SHA-1, first 20 bytes of the id field).
    pub id: [u8; 20],
    /// What the kernel is for (`check_image`; arm64 from the header alone).
    pub arch: KernelArch,
}

/// Header fields only (first 2 KiB): length and name, no id check.
pub fn image_header(b: &[u8]) -> Result<ImageInfo, String> {
    if b.len() < 608 || &b[..8] != b"ANDROID!" {
        return Err("no Android boot image (magic ANDROID!)".into());
    }
    let [ks, rs, ss, page] = [8, 16, 24, 36].map(|o| u32::from_le_bytes(crate::bytes_at(b, o)) as usize);
    if page != 2048 {
        return Err(format!("page size {} (the loader takes 2048)", page));
    }
    let up = |n: usize| n.div_ceil(page) * page;
    let len = page + up(ks) + up(rs) + up(ss);
    if len > IMAGE_MAX {
        return Err(format!("image of {} bytes does not fit recovery ({} bytes)", len, IMAGE_MAX));
    }
    let name = String::from_utf8_lossy(&b[48..64]).trim_end_matches('\0').to_string();
    let mut id = [0u8; 20];
    id.copy_from_slice(&b[576..596]);
    Ok(ImageInfo { len, name, id, arch: KernelArch::Arm64 })
}

/// The whole image: header, section lengths and the loader's SHA-1 id (an image the loader would refuse is
/// refused here, before anything is written).
pub fn check_image(b: &[u8]) -> Result<ImageInfo, String> {
    let info = image_header(b)?;
    if b.len() < info.len {
        return Err(format!("image is {} bytes, its header needs {}", b.len(), info.len));
    }
    let [ks, rs, ss] = [8, 16, 24].map(|o| u32::from_le_bytes(crate::bytes_at(b, o)) as usize);
    for (n, s) in [("kernel", ks), ("ramdisk", rs), ("second", ss)] {
        if s % 4 != 0 {
            return Err(format!("{} length {} is not a multiple of 4 (the loader's hash engine refuses it)", n, s));
        }
    }
    let page = 2048;
    let k0 = page;
    let r0 = k0 + ks.div_ceil(page) * page;
    let s0 = r0 + rs.div_ceil(page) * page;
    let id = sha1(&[
        &b[k0..k0 + ks],
        &(ks as u32).to_le_bytes(),
        &b[r0..r0 + rs],
        &(rs as u32).to_le_bytes(),
        &b[s0..s0 + ss],
        &(ss as u32).to_le_bytes(),
        &b[32..576],
    ]);
    if id != info.id || b[596..608].iter().any(|&x| x != 0) {
        return Err(format!(
            "image id mismatch (header {}, content {}): the loader would refuse it",
            hex(&info.id),
            hex(&id)
        ));
    }
    let Some(arch) = KernelArch::of(&b[k0..k0 + ks]) else {
        return Err("kernel is neither an arm64 Image nor an x86_64 bzImage".into());
    };
    // where the loader puts the parts (docs/boot.md): the kernel at 0x280000 below 0x3a00000, ramdisk and second at
    // 0x4bf0000 together below 0x3000000 bytes
    let [kaddr, raddr] = [12, 20].map(|o| u32::from_le_bytes(crate::bytes_at(b, o)));
    if kaddr != 0x0028_0000 || raddr != 0x04bf_0000 {
        return Err(format!(
            "load addresses kernel {:#x}, ramdisk {:#x} (the loader uses 0x280000 and 0x4bf0000)",
            kaddr, raddr
        ));
    }
    if 0x0028_0000 + ks > 0x03a0_0000 {
        return Err(format!("kernel of {} bytes reaches past 0x3a00000", ks));
    }
    if rs + ss >= 0x0300_0000 {
        return Err(format!("ramdisk and second of {} bytes reach past 0x3000000", rs + ss));
    }
    Ok(ImageInfo { arch, ..info })
}

/// `check_image` and the image is one `backend` starts (`Backend::check_startable`), for a kernel of either kind:
/// what a package is, as the host tools (`oos-update pack`, `verify`) say it, which run on no scope and have no
/// running image to compare its kernel with.
pub fn check_image_startable(b: &[u8], backend: Backend) -> Result<ImageInfo, String> {
    let info = check_image(b)?;
    backend.check_startable(b)?;
    Ok(info)
}

/// `check_image_startable` and the image's kernel is of the kind the running image starts
/// (`KernelArch::of_board_file`): what an image must pass before it is written to the card, kept as the rollback
/// image, written back or selected.
pub fn check_image_for(b: &[u8], backend: Backend) -> Result<ImageInfo, String> {
    let info = check_image_startable(b, backend)?;
    KernelArch::of_board_file().check(&info)?;
    Ok(info)
}

/// The card (or, in tests, a file laid out like it).
pub struct Card {
    f: File,
    write: bool,
    pub backend: Backend,
    /// tests: the next write of this region stops half way, as in a power cut
    #[cfg(test)]
    pub cut: Option<Region>,
}

impl Card {
    pub fn open(path: &Path, write: bool) -> std::io::Result<Card> {
        let f = OpenOptions::new().read(true).write(write).open(path)?;
        identity::check(&f)?;
        Ok(Card {
            f,
            write,
            backend: Backend::of_board_file(),
            #[cfg(test)]
            cut: None,
        })
    }

    /// Extra test keys and host-only update paths are allowed only for regular files.
    pub fn is_file(&self) -> std::io::Result<bool> {
        Ok(self.f.metadata()?.is_file())
    }

    pub fn read(&mut self, lba: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let mut b = vec![0u8; len];
        self.f.seek(SeekFrom::Start(lba * SECTOR))?;
        self.f.read_exact(&mut b)?;
        Ok(b)
    }

    /// The partition table, required before every raw write: the stock one, or on a card of our own the GPT with
    /// `oos-image` and `oos-rollback` exactly on the two image regions.
    pub fn check_layout(&mut self) -> Result<(), String> {
        match self.backend {
            Backend::StockRecovery => self.check_parm(),
            Backend::Uboot => self.check_gpt(),
        }
    }

    /// The primary GPT, checked as a whole (a damaged, half-written or truncated card, or one of another layout, is
    /// refused): header and entry array CRCs, the entry array before the usable range, the usable range on the card,
    /// every used partition inside it, `oos-image` and `oos-rollback` once each, on the image regions and overlapped
    /// by no other partition.
    fn check_gpt(&mut self) -> Result<(), String> {
        let refuse = |what: String| Err(format!("{}: not a sound GPT card of this build, nothing written", what));
        let hdr = self.read(1, 512).map_err(|e| format!("cannot read the GPT header: {}", e))?;
        if &hdr[..8] != b"EFI PART" {
            return Err("no GPT on the card: not a card of this build, nothing written".into());
        }
        let u64_at = |b: &[u8], o: usize| u64::from_le_bytes(crate::bytes_at(b, o));
        let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(crate::bytes_at(b, o));
        let hsize = u32_at(&hdr, 12) as usize;
        if !(92..=512).contains(&hsize) {
            return refuse(format!("GPT header size {}", hsize));
        }
        let mut h = hdr[..hsize].to_vec();
        h[16..20].fill(0);
        if crate::crc32(&h) != u32_at(&hdr, 16) {
            return refuse("GPT header CRC mismatch".into());
        }
        let (my_lba, first_usable, last_usable) = (u64_at(&hdr, 24), u64_at(&hdr, 40), u64_at(&hdr, 48));
        let (entries_lba, n, size) = (u64_at(&hdr, 72), u32_at(&hdr, 80) as usize, u32_at(&hdr, 84) as usize);
        if my_lba != 1 {
            return refuse(format!("GPT header says it lies at LBA {}", my_lba));
        }
        if !(128..=4096).contains(&size) || !size.is_power_of_two() || n == 0 || n > 1024 {
            return refuse(format!("GPT with {} entries of {} bytes", n, size));
        }
        // the header's fields are the card's, not ours: an entry LBA near the end of the u64 range must not wrap
        let Some(table_end) = entries_lba.checked_add(((n * size) as u64).div_ceil(SECTOR)) else {
            return refuse(format!("GPT entries at LBA {}: past the end of any card", entries_lba));
        };
        if entries_lba < 2 || table_end > first_usable || first_usable > last_usable {
            return refuse(format!(
                "GPT entries at LBA {}..{}, usable LBA {}..{}",
                entries_lba, table_end, first_usable, last_usable
            ));
        }
        let sectors =
            self.f.seek(SeekFrom::End(0)).map_err(|e| format!("cannot find the card's size: {}", e))? / SECTOR;
        if last_usable >= sectors {
            return refuse(format!(
                "the card has {} sectors, its GPT uses up to LBA {} (a card too small, or a truncated image)",
                sectors, last_usable
            ));
        }
        let table = self.read(entries_lba, n * size).map_err(|e| format!("cannot read the GPT entries: {}", e))?;
        if crate::crc32(&table) != u32_at(&hdr, 88) {
            return refuse("GPT entry array CRC mismatch".into());
        }
        // the used entries (type GUID not zero): name, first and last sector
        let mut parts = Vec::new();
        for e in table.chunks(size).filter(|e| e[..16].iter().any(|&b| b != 0)) {
            let name: String = char::decode_utf16(
                e[56..128].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0),
            )
            .map(|c| c.unwrap_or('?'))
            .collect();
            let (start, end) = (u64_at(e, 32), u64_at(e, 40));
            if start > end || start < first_usable || end > last_usable {
                return refuse(format!(
                    "GPT partition {} is sectors {}..{}, outside the usable LBA {}..{}",
                    name, start, end, first_usable, last_usable
                ));
            }
            parts.push((name, start, end));
        }
        let mut images = Vec::new();
        for (want, lba) in [(GPT_IMAGE, RECOVERY_LBA), (GPT_ROLLBACK, SLOT_LBA)] {
            let mut it = parts.iter().enumerate().filter(|(_, p)| p.0 == want);
            let Some((i, &(_, start, end))) = it.next() else {
                return Err(format!(
                    "GPT without {} and {}: not a card of this build, nothing written",
                    GPT_IMAGE, GPT_ROLLBACK
                ));
            };
            if it.next().is_some() {
                return refuse(format!("GPT with more than one partition {}", want));
            }
            if start != lba || end + 1 < lba + IMAGE_SECTORS {
                return Err(format!(
                    "GPT partition {} is sectors {}..{}, not {} + {}: nothing written",
                    want, start, end, lba, IMAGE_SECTORS
                ));
            }
            images.push((i, want, start, end));
        }
        for &(i, want, start, end) in &images {
            for (j, (name, s, e)) in parts.iter().enumerate() {
                if j != i && *s <= end && start <= *e {
                    return refuse(format!(
                        "GPT partition {} (sectors {}..{}) overlaps {} (sectors {}..{})",
                        name, s, e, want, start, end
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_parm(&mut self) -> Result<(), String> {
        let raw = self.read(PARM_LBA, 1024).map_err(|e| format!("cannot read the PARM block: {}", e))?;
        let text: String = raw.iter().filter(|&&c| c != 0).map(|&c| (c as char).to_ascii_lowercase()).collect();
        if !text.starts_with("parm") {
            return Err("unexpected partition table (missing PARM magic): nothing written".into());
        }
        for w in ACTIVE.parm_marks {
            if !text.contains(w) {
                return Err(format!(
                    "unexpected partition table (no '{}'): not the stock {} layout, nothing written",
                    w, ACTIVE.family_name
                ));
            }
        }
        Ok(())
    }

    /// Header info of the image in `r`, if it holds one.
    pub fn header(&mut self, r: Region) -> std::io::Result<Option<ImageInfo>> {
        let h = self.read(r.lba(), 2048)?;
        Ok(image_header(&h).ok())
    }

    /// The image in `r`, `len` bytes, and its SHA-256.
    pub fn read_image(&mut self, r: Region, len: usize) -> std::io::Result<(Vec<u8>, [u8; 32])> {
        let b = self.read(r.lba(), len.min(IMAGE_MAX))?;
        let mut s = Sha256::new();
        s.update(&b);
        Ok((b, s.finish()))
    }

    /// True when the region holds only zeros (read in 1 MiB pieces).
    pub fn region_empty(&mut self, r: Region) -> std::io::Result<bool> {
        let step = 1 << 20;
        let mut off = 0usize;
        while off < r.max() {
            let b = self.read(r.lba() + (off as u64) / SECTOR, step)?;
            if b.iter().any(|&x| x != 0) {
                return Ok(false);
            }
            off += step;
        }
        Ok(true)
    }

    /// Write `img` to `r` and read it back from the card. Only these regions can be written, and only an image no
    /// longer than the region.
    pub fn write_image(&mut self, r: Region, img: &[u8]) -> Result<(), String> {
        if img.len() > r.max() {
            return Err(format!("{} bytes do not fit {}", img.len(), r.name()));
        }
        let mut data = img.to_vec();
        data.resize(img.len().div_ceil(SECTOR as usize) * SECTOR as usize, 0);
        self.write_checked(r.area(), r.lba() * SECTOR, &data)
    }

    /// The only raw write boundary: named ranges, stock layout, sync, cache eviction and readback.
    pub fn write_checked(&mut self, area: &str, offset: u64, data: &[u8]) -> Result<(), String> {
        check_range(area, offset, data.len())?;
        if !self.write {
            return Err("card opened read only".into());
        }
        self.check_layout()?;
        let io = |e: std::io::Error| format!("writing {area}: {e}");
        self.f.seek(SeekFrom::Start(offset)).map_err(io)?;
        #[cfg(test)]
        if self.cut.is_some_and(|r| r.lba() * SECTOR == offset) {
            self.cut = None;
            self.f.write_all(&data[..data.len() / 2]).map_err(io)?;
            return Err("power cut".into());
        }
        self.f.write_all(data).map_err(io)?;
        self.f.sync_all().map_err(io)?;
        self.drop_cache(offset, data.len());
        self.f.seek(SeekFrom::Start(offset)).map_err(io)?;
        let mut back = vec![0; data.len()];
        self.f.read_exact(&mut back).map_err(io)?;
        if back != data {
            return Err(format!("READ-BACK MISMATCH in {area}"));
        }
        Ok(())
    }

    /// After a write: forget the cached pages, so the read-back comes from the card.
    fn drop_cache(&self, off: u64, len: usize) {
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::fd::AsRawFd;
            // only whole pages are dropped: round the range out, or the read-back of the last part (and of the one
            // sector of the magic) would come from the cache
            let (a, e) = (off & !4095, (off + len as u64 + 4095) & !4095);
            libc::posix_fadvise(self.f.as_raw_fd(), a as i64, (e - a) as i64, libc::POSIX_FADV_DONTNEED);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (off, len);
    }

    pub fn boot_magic(&mut self) -> std::io::Result<[u8; 4]> {
        let b = self.read(BOOT_LBA, 4)?;
        Ok([b[0], b[1], b[2], b[3]])
    }

    /// The next power-on starts OOS: on the stock card when `boot` begins with `OOSK` (Err for a magic that is neither
    /// `OOSK` nor `KRNL`, or one that cannot be read); always on a card of our own, whose U-Boot starts `oos-image`
    /// (`oos-rollback` after starts that did not reach rcS) and which has no `boot` to read.
    pub fn starts_oos(&mut self) -> Result<bool, String> {
        if !self.backend.has_stock() {
            return Ok(true);
        }
        match &self.boot_magic().map_err(|e| format!("boot magic unreadable: {}", e))? {
            b"OOSK" => Ok(true),
            b"KRNL" => Ok(false),
            m => Err(format!("unknown boot magic {m:02x?}")),
        }
    }

    /// Select OOS for the next power-on (`KRNL` -> `OOSK` at the start of `boot`, like `oos-boot-oos-again`).
    /// Ok(false) when it already was `OOSK`, and always on a card of our own, which has only OOS.
    pub fn arm_oos(&mut self) -> Result<bool, String> {
        if self.backend == Backend::Uboot {
            return Ok(false);
        }
        self.set_magic(b"OOSK", b"KRNL")
    }

    /// Select stock for the next power-on (`OOSK` -> `KRNL`, like `oos-oneshot`). Ok(false) when it already was `KRNL`.
    /// Before `recovery` is written: a power cut in the write then starts the intact stock image in `boot`. With `OOSK`
    /// the loader would refuse the half-written `recovery` and go on to `backup`, which may be empty (Rockusb).
    pub fn disarm_oos(&mut self) -> Result<bool, String> {
        if self.backend == Backend::Uboot {
            return Ok(false);
        }
        self.set_magic(b"KRNL", b"OOSK")
    }

    fn set_magic(&mut self, to: &[u8; 4], from: &[u8; 4]) -> Result<bool, String> {
        let current = self.boot_magic().map_err(|e| e.to_string())?;
        if &current == to {
            return Ok(false);
        }
        if &current != from {
            return Err(format!("unknown boot magic {current:02x?}: left alone"));
        }
        self.write_checked("boot", BOOT_LBA * SECTOR, to)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rejected raw writes at the edges of the data partition leave it and both guard sectors as they were.
    /// The card is a sparse regular file in the temp directory; no device is touched.
    #[test]
    fn rejected_writes_keep_the_data_partition_and_its_guard_sectors() {
        let path = std::env::temp_dir().join(format!("oos-card-data-boundary-{}", std::process::id()));
        let mut image = OpenOptions::new().create_new(true).read(true).write(true).open(&path).unwrap();
        let mut card = Card::open(&path, true).unwrap();
        std::fs::remove_file(&path).unwrap();

        let sector = SECTOR as usize;
        let data_len = (ACTIVE.layout.oosdata_sectors * SECTOR) as usize;
        let start = OOSDATA_LBA * SECTOR;
        let mut original = vec![0x5a; data_len + 2 * sector];
        original[..sector].fill(0xc3);
        original[sector + data_len..].fill(0x3c);
        image.seek(SeekFrom::Start(start - SECTOR)).unwrap();
        image.write_all(&original).unwrap();
        image.seek(SeekFrom::Start(PARM_LBA * SECTOR)).unwrap();
        write!(image, "PARM {}", ACTIVE.parm_marks.join(" ")).unwrap();
        card.check_layout().unwrap();

        let payload = [0xa5; SECTOR as usize];
        for area in ["boot", "recovery", "rollback", "fallback", "data", "oosdata", "backup"] {
            assert!(card.write_checked(area, start, &payload).is_err(), "{area} at the start of the data partition");
        }
        assert!(card.write_checked("rollback", start - SECTOR, &[0; SECTOR as usize + 1]).is_err());
        assert!(card.write_checked("fallback", start - SECTOR, &[0; SECTOR as usize + 1]).is_err());
        let fallback_end = SLOT_LBA * SECTOR;
        assert!(card.write_checked("fallback", fallback_end - SECTOR, &[0; SECTOR as usize + 1]).is_err());
        assert!(card.write_checked("data", start + data_len as u64 - SECTOR, &payload).is_err());
        let after = card.read(OOSDATA_LBA - 1, original.len()).unwrap();
        let changed = after.iter().zip(&original).position(|(a, b)| a != b);
        assert_eq!(changed, None, "first changed byte, counted from the lower guard sector");
    }

    /// An offset plus length that wraps the 64-bit address is refused with the overflow error, before the card is
    /// seeked or written. The data partition and both
    /// guard sectors stay as they were.
    #[test]
    fn a_range_that_wraps_the_address_is_refused_before_any_write() {
        let path = std::env::temp_dir().join(format!("oos-card-wrap-{}", std::process::id()));
        let mut image = OpenOptions::new().create_new(true).read(true).write(true).open(&path).unwrap();
        let mut card = Card::open(&path, true).unwrap();
        std::fs::remove_file(&path).unwrap();

        let sector = SECTOR as usize;
        let data_len = (ACTIVE.layout.oosdata_sectors * SECTOR) as usize;
        let mut original = vec![0x5a; data_len + 2 * sector];
        original[..sector].fill(0xc3);
        original[sector + data_len..].fill(0x3c);
        image.seek(SeekFrom::Start(OOSDATA_LBA * SECTOR - SECTOR)).unwrap();
        image.write_all(&original).unwrap();
        image.seek(SeekFrom::Start(PARM_LBA * SECTOR)).unwrap();
        write!(image, "PARM {}", ACTIVE.parm_marks.join(" ")).unwrap();
        card.check_layout().unwrap();
        let size = image.metadata().unwrap().len();

        let payload = [0xa5; SECTOR as usize];
        for area in ["boot", "recovery", "rollback", "fallback"] {
            // the smallest offset whose end wraps to zero, and the largest offset
            for offset in [u64::MAX - payload.len() as u64 + 1, u64::MAX] {
                let err = card.write_checked(area, offset, &payload).unwrap_err();
                assert_eq!(err, "storage range overflow", "{area} at {offset}");
            }
        }
        assert_eq!(image.metadata().unwrap().len(), size, "the card was not extended");
        let after = card.read(OOSDATA_LBA - 1, original.len()).unwrap();
        let changed = after.iter().zip(&original).position(|(a, b)| a != b);
        assert_eq!(changed, None, "first changed byte, counted from the lower guard sector");
    }
}
