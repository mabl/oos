// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! One program drives the MHO900's acquisition board at a time. Loading the FPGA while another program reads the
//! board through the register window locked an MHO98 up (issue #491); two programs writing the same registers would
//! each compose their words from shadows the other has changed. So every program that powers, loads, writes or reads
//! the board takes this lock first and holds it for as long as it drives the board: `oos-fpgad bringup` and
//! `mho-start` for their run, oos-ui's acquisition thread for its life. A program that finds it held refuses, naming
//! the holder; nothing waits for it.
//!
//! The lock is an advisory `flock` on `LOCK` in a folder of its own in RAM (`RUN_DIR`, made 0700), so it ends with
//! the process that holds it, whatever way that ends, and a new boot has none.

use std::io::Write;
use std::path::Path;

/// The folder of the board's run-time files (the lock, the start's hand-over), root's alone.
pub const RUN_DIR: &str = "/run/oos-mho";
/// The lock file.
pub const LOCK: &str = "/run/oos-mho/board.lock";

/// The lock, held until it is dropped.
#[derive(Debug)]
pub struct Lock {
    _file: std::fs::File,
}

/// Makes `dir` (and its parents) with mode 0700 when it is not there. An existing one must be a folder itself (not a
/// link) that no group or other user may write, else Err: a folder others can change could swap the file a name
/// stands for.
pub fn run_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() && m.permissions().mode() & 0o022 == 0 => Ok(()),
        Ok(_) => Err(format!("{}: not a folder only its owner may write", dir.display())),
        Err(_) => std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("{}: {}", dir.display(), e)),
    }
}

/// Takes the lock at `path` for `who` (the program and what it does, for the refusal another program prints): its
/// folder made first (`run_dir`), the file opened (0600 when new), the lock taken without waiting, then `who` and the
/// process ID written into the file. Err names the holder when another program holds it, or the error.
pub fn take(path: &Path, who: &str) -> Result<Lock, String> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(d) = path.parent() {
        run_dir(d)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| format!("{}: {}", path.display(), e))?;
    if !f.metadata().map_err(|e| format!("{}: {}", path.display(), e))?.is_file() {
        return Err(format!("{}: not a file", path.display()));
    }
    match f.try_lock() {
        Ok(()) => {
            let name = format!("{} (pid {})\n", who, std::process::id());
            f.set_len(0)
                .and_then(|_| f.write_all(name.as_bytes()))
                .map_err(|e| format!("{}: {}", path.display(), e))?;
            Ok(Lock { _file: f })
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let holder = std::fs::read_to_string(path).unwrap_or_default();
            let holder = holder.trim();
            Err(format!(
                "{} drives the acquisition board (it holds {})",
                if holder.is_empty() { "another program" } else { holder },
                path.display()
            ))
        }
        Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {}", path.display(), e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("oos-mho-lock-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    // Break it catches: a second driver let in while the first holds the lock, a refusal that does not name the
    // holder, a lock that outlives its holder, a folder others can read.
    #[test]
    fn one_driver_at_a_time() {
        let d = dir("one");
        let path = d.join("run/board.lock");
        let first = take(&path, "oos-fpgad bringup").unwrap();
        let mode = std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let e = take(&path, "oos-ui").unwrap_err();
        assert!(e.starts_with(&format!("oos-fpgad bringup (pid {}) drives", std::process::id())), "{}", e);
        drop(first);
        let second = take(&path, "oos-ui").unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("oos-ui (pid "));
        assert!(take(&path, "oos-fpgad").unwrap_err().contains("oos-ui"));
        drop(second);
        std::fs::remove_dir_all(&d).unwrap();
    }

    // Break it catches: an existing folder's mode changed, a file that cannot be made taken as the lock, a folder
    // others may write or a link taken as the lock's place, a link or a folder taken as the lock file.
    #[test]
    fn an_existing_folder_is_kept_and_a_bad_path_refused() {
        let d = dir("keep");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        let l = take(&d.join("board.lock"), "x").unwrap();
        assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o755);
        drop(l);
        assert!(take(&d.join("board.lock/x"), "x").is_err());
        std::os::unix::fs::symlink(d.join("board.lock"), d.join("link.lock")).unwrap();
        assert!(take(&d.join("link.lock"), "x").is_err(), "a link as the lock file");
        std::fs::create_dir(d.join("dir.lock")).unwrap();
        assert!(take(&d.join("dir.lock"), "x").is_err(), "a folder as the lock file");
        let open = d.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(take(&open.join("board.lock"), "x").unwrap_err().contains("only its owner may write"));
        std::os::unix::fs::symlink(&d, d.join("via")).unwrap();
        assert!(take(&d.join("via/board.lock"), "x").unwrap_err().contains("not a folder"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
