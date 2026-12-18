// SPDX-License-Identifier: GPL-2.0-or-later
//! Validate the opened object, independently of its spelling or any symlinks.
#[cfg(any(target_os = "linux", test))]
use std::path::Path;
use std::{fs, io};

pub(super) fn check(file: &fs::File) -> io::Result<()> {
    // Production scope builds accept only the card. `sim` also covers integration tests on Linux arm64.
    check_with_images(
        file,
        cfg!(test) || cfg!(feature = "sim") || !cfg!(all(target_os = "linux", target_arch = "aarch64")),
    )
}

fn check_with_images(file: &fs::File, images: bool) -> io::Result<()> {
    let meta = file.metadata()?;
    if images && meta.is_file() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        if meta.file_type().is_block_device() {
            let number = meta.rdev();
            return controller(
                Path::new(&format!("/sys/dev/block/{}:{}", libc::major(number), libc::minor(number))),
                &super::card_controller(),
            );
        }
    }
    Err(io::Error::other("card must be the board's whole SD block device (image files are host/test only)"))
}

#[cfg(any(target_os = "linux", test))]
fn controller(sys: &Path, expected: &str) -> io::Result<()> {
    if sys.join("partition").try_exists()? {
        return Err(io::Error::other("card is a partition, not the whole SD device"));
    }
    let device = fs::canonicalize(sys.join("device"))?;
    if crate::target::on_card_controller(&device, expected) {
        Ok(())
    } else {
        Err(io::Error::other("card is not on the board's SD controller"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn regular_images_are_host_or_test_inputs_only() {
        let path = std::env::temp_dir().join(format!("oos-card-image-{}", std::process::id()));
        let file = fs::File::create(&path).unwrap();
        assert!(check_with_images(&file, true).is_ok());
        assert!(check_with_images(&file, false).is_err());
        assert!(check(&file).is_ok());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn controller_resolves_aliased_sysfs_device() {
        let root = std::env::temp_dir().join(format!("oos-card-controller-alias-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let expected = crate::target::ACTIVE.card_controller;
        let device = root.join(format!("{expected}.mmc/mmc_host/mmc1/mmc1:0001"));
        let block = device.join("block/mmcblk1");
        fs::create_dir_all(&block).unwrap();
        symlink("../..", block.join("device")).unwrap();
        let sys = root.join("179:8");
        symlink(&block, &sys).unwrap();

        let verdict = controller(&sys, expected);
        fs::remove_dir_all(root).unwrap();
        verdict.unwrap();
    }

    #[test]
    fn controller_identity_ignores_names_and_refuses_partitions_and_lookalikes() {
        let root = std::env::temp_dir().join(format!("oos-card-identity-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let expected = crate::target::ACTIVE.card_controller;
        for suffix in [".mmc", ".dwmmc", "-other"] {
            let node = root.join(format!("{expected}{suffix}"));
            fs::create_dir_all(&node).unwrap();
            let sys = root.join("179:8");
            fs::create_dir_all(&sys).unwrap();
            symlink(&node, sys.join("device")).unwrap();
            assert_eq!(controller(&sys, expected).is_ok(), suffix != "-other");
            fs::write(sys.join("partition"), "1").unwrap();
            assert!(controller(&sys, expected).is_err());
            fs::remove_file(sys.join("partition")).unwrap();
            fs::remove_file(sys.join("device")).unwrap();
        }
        assert!(controller(&root.join("missing"), expected).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
