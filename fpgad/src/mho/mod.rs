// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The commands of oos-fpgad for the MHO900 (docs/mho.md): OOS drives none of this board's acquisition hardware, so
//! every command but `model` (main.rs) and `help` is refused.

pub(crate) fn run(cmd: &str, _: &[String]) {
    let family = oos_hal::target::ACTIVE.family_name;
    match cmd {
        "help" | "--help" | "-h" => {
            println!("oos-fpgad for the {}: `model` prints the unit. Nothing else drives {} hardware.", family, family);
        }
        _ => {
            eprintln!("oos-fpgad: OOS drives no {} hardware (docs/mho.md)", family);
            std::process::exit(3);
        }
    }
}
