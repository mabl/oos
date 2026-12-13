// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The settings and capture identity shared by the screen and the acquisition thread.

use super::{board, Board};
#[cfg(oos_board = "mho")]
use crate::model::TrigType;
use crate::model::{gen_count, Model};

#[cfg(oos_board = "mho")]
pub(crate) fn mho_average_software_trigger(m: &Model) -> bool {
    m.trig_type != TrigType::Edge || m.zones.iter().any(crate::zone::Zone::usable)
}

/// The request of `m` differs from the one published last (`publish_hw`), the raw read aside: `Source::hw_hold` moves
/// the stamp for it, and `Source::hw_request_moved` tells a reader before that step. `want` is the request of `m`.
/// On the MHO's own path only what its owner acquires counts: the request and the slow mode, not the cores nor the
/// generator.
pub(crate) fn request_moved(g: &crate::board::Shared, m: &Model, want: &crate::board::Want) -> bool {
    if own_path(g) {
        return g.want.is_some() && (want_moved(g, m, want) || g.slow != board().slow_mode(m));
    }
    g.want.is_some()
        && (want_moved(g, m, want)
            || g.slow != board().slow_mode(m)
            || g.cores != m.cores
            || (0..gen_count()).any(|i| g.afg[i] != Some(board().gen(&m.gen_ch(i)))))
}

/// The MHO's own path drives the board (`Retained::own`); false on every other board and path.
pub(crate) fn own_path(g: &crate::board::Shared) -> bool {
    #[cfg(oos_board = "mho")]
    if g.mho_raw.own {
        return true;
    }
    let _ = g;
    false
}

/// `want`, the request of `m`, is not the one published last. On the MHO's own path a request that its running owner
/// takes as the one it has (`board::mho::same_own_request`: a position within the same sample, a band the 1 GSa/s
/// hold resolves to the same one) is no move: the stamp stays, and with it a Single's capture and receipt
/// (`Source::mho_single_edit`) and the generation of a waiting capture. In STOP, before the owner's first look and once
/// it ended, it compares as published.
fn want_moved(g: &crate::board::Shared, m: &Model, want: &crate::board::Want) -> bool {
    #[cfg(oos_board = "mho")]
    if g.mho_raw.own {
        let software_trigger = mho_average_software_trigger(m);
        let published = g.want.as_ref() == Some(want) && g.mho_raw.average_software_trigger == software_trigger;
        return !published && !crate::board::mho::same_own_request(g, want, software_trigger);
    }
    let _ = m;
    g.want.as_ref() != Some(want)
}

/// What `publish_hw` hands to the acquisition thread.
#[derive(Clone, Copy)]
pub(crate) enum Publish<'a> {
    /// The whole request of the model: its settings with the stamp `Source::hw_hold` decided on.
    Request(&'a Model, super::DeepWant),
    /// Only the stamp CLEAR moved: the settings stay those `hw_hold` published last (a mixed-bus candidate is not the
    /// model).
    Stamp(&'a Model),
    /// No request at all, the stamp as it is: the MHO's own owner arms nothing until the next `Request`
    /// (`withdraw_hw`).
    #[cfg(oos_board = "mho")]
    Withdraw,
}

/// The settings and identity that the hardware consumes as one request; the caller owns the shared lock. The one writer
/// of `Shared::want` and `Shared::stamp` (`identity_tests` holds the rest of `ui/src` to reading them):
/// `Source::hw_hold` decides whether a changed request moves the stamp and publishes it, the step's `acquire_hw`
/// publishes the request of the model again, CLEAR only the stamp it moved. On the MHO's own path a request is also
/// withdrawn here (`Publish::Withdraw`).
pub(crate) fn publish_hw(g: &mut crate::board::Shared, what: Publish) {
    let m = match what {
        Publish::Request(m, _) | Publish::Stamp(m) => m,
        #[cfg(oos_board = "mho")]
        Publish::Withdraw => {
            g.want = None;
            return;
        }
    };
    g.stamp = m.hw_stamp;
    let Publish::Request(_, deep_raw) = what else { return };
    g.want = Some(board().want(m));
    g.deep_raw = deep_raw;
    g.slow = board().slow_mode(m);
    g.cores = m.cores;
    g.avg_clear = m.hw_avg_clear;
    publish_afg(g, m);
    // the MHO's own path: whether its trigger is decided in software is part of the request, and a changed effective
    // request advances its generation and takes the frames of the old one out of the queue (`board::mho::sync_own`,
    // which changes nothing while held)
    #[cfg(oos_board = "mho")]
    if g.mho_raw.own {
        g.mho_raw.average_software_trigger = mho_average_software_trigger(m);
        crate::board::mho::sync_own(g);
    }
}

/// The MHO's own path withdraws the request it has under the caller's lock (`Publish::Withdraw`): the owner's held pass
/// once it answered the final request, and the owner's withdrawal when it ends, as the screen does for a cancelled or
/// edited Average Single and for CLEAR. The stamp stays; nothing is armed until the screen publishes a request again.
#[cfg(oos_board = "mho")]
pub(crate) fn withdraw_hw(g: &mut crate::board::Shared) {
    publish_hw(g, Publish::Withdraw);
}

pub(crate) fn publish_afg(g: &mut crate::board::Shared, m: &Model) {
    for i in 0..gen_count() {
        g.afg[i] = Some(board().gen(&m.gen_ch(i)));
    }
}
