// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The network page (network box in the top bar, or System > Network): overview of the interfaces, and finding, joining
//! and forgetting WLAN networks through a USB stick (docs/wlan.md). `/bin/oos-wlan`
//! runs the driver, wpa_supplicant and DHCP; a worker thread here talks to wpa_supplicant, so that nothing waits on
//! the radio in the frame loop. Passwords come from the on-screen keyboard (`Osk`); only their derived key leaves
//! this file, except for a WPA3-only network, whose password goes to wpa_supplicant itself (SAE has no derived key).
//! `Network` keeps what the main loop last read of the interfaces, for this page and the top bar.

use super::service::Service;
use super::*;
use oos_hal::wlan::{self, Ctrl, Net, Saved, Security, Status};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a join may take before it counts as failed.
const JOIN_TIMEOUT: Duration = Duration::from_secs(30);
/// wpa_supplicant's state is read this often.
const POLL: Duration = Duration::from_secs(2);
/// Characters of a network name in a picker line.
const NAME_MAX: usize = 24;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum How {
    /// a network already saved
    Saved(u32),
    Open,
    Pass(String),
    /// a WPA3-only network: the password itself goes to wpa_supplicant (`wlan::Key::Sae`)
    Sae(String),
}

enum Job {
    /// true: in the background, the list stays as it is until the results come
    Scan(bool),
    /// with the drain's mark of a power action handed on (drain.rs): set, the networks are not written to the card
    Join(Vec<u8>, How, Arc<AtomicBool>),
    Forget(u32, Arc<AtomicBool>),
}

pub(super) enum Report {
    Link(Link),
    /// a scan's results, and whether it ran in the background
    Scan(bool, Result<Vec<Net>, String>),
    Done(Result<String, String>),
}

/// What the worker last saw.
#[derive(Clone, Debug, Default)]
pub(super) struct Link {
    /// wlan0 exists: a stick with a working driver
    pub stick: bool,
    /// wpa_supplicant answers
    pub ctrl: bool,
    pub status: Status,
    pub signal: Option<i32>,
    pub saved: Vec<Saved>,
}

/// The network as the main loop last read it (ADR 0062): what the top bar, the network page and the remote services
/// show.
#[derive(Default)]
pub struct Network {
    /// IPv4 address shown in the top bar ("" = no network)
    pub addr: String,
    /// its interface (eth0, wlan0)
    pub iface: String,
    /// all interfaces with an address: name, address
    pub ifs: Vec<(String, String)>,
    /// no DHCP answer at the start: the fixed address of rcS
    pub fixed: bool,
    /// a cable in the LAN port with a link
    pub eth_link: bool,
    /// one more autonegotiation for a link at 10 Mbit/s; the main loop drives it (ethlink.rs)
    pub eth: crate::ethlink::Retry,
    /// a WLAN stick is plugged in (its interface exists), read every 2 s by `usb_poll`; the page reads it too, so a
    /// test never sees the WLAN of the computer it runs on
    pub(super) wlan_stick: bool,
}

#[derive(Default)]
pub(super) struct WlanUi {
    pub link: Link,
    pub nets: Vec<Net>,
    /// a scan or join is running (the text is for the status dialog)
    pub busy: Option<&'static str>,
    pub osk: Option<Osk>,
    /// for each network of `nets`: the scans in a row it was missing from
    misses: Vec<u8>,
    /// a background scan runs
    scanning: bool,
    /// when the last scan ended or a background one started (`Ui::now`)
    scanned_at: f64,
    /// a join or forget is out: it saves the networks to the card (drain.rs waits for its `Done`)
    saving: bool,
    /// the network of the list whose password the keyboard asks for takes only SAE: kept from the tap, as the list
    /// may drop it while the password is typed
    pass_sae: Option<Vec<u8>>,
    service: Service<Job, Report>,
}

fn short(name: &str) -> String {
    if name.chars().count() <= NAME_MAX {
        return name.to_string();
    }
    format!("{}\u{2026}", name.chars().take(NAME_MAX - 1).collect::<String>())
}

pub(super) fn stick_there() -> bool {
    Path::new("/sys/class/net").join(wlan::IFACE).exists()
}

fn link() -> (Option<Ctrl>, Link) {
    let mut l = Link { stick: stick_there(), ..Link::default() };
    if !l.stick {
        return (None, l);
    }
    let Ok(c) = Ctrl::open(Path::new(wlan::CTRL)) else { return (None, l) };
    if let Ok(s) = c.status() {
        l.ctrl = true;
        l.signal = if s.connected() { c.signal() } else { None };
        l.status = s;
        l.saved = c.networks().unwrap_or_default();
    }
    (Some(c), l)
}

fn with_ctrl<T>(f: impl FnOnce(&Ctrl) -> Result<T, String>) -> Result<T, String> {
    if !stick_there() {
        return Err("No WLAN stick found".into());
    }
    f(&Ctrl::open(Path::new(wlan::CTRL)).map_err(|_| "WLAN is not ready yet".to_string())?)
}

/// A scan, read when wpa_supplicant says it is complete (CTRL-EVENT-SCAN-RESULTS): a dual-band stick takes several
/// seconds, and results read earlier hold only the channels done so far. The whole BSS table, not SCAN_RESULTS,
/// which ends at 4096 bytes.
fn scan() -> Result<Vec<Net>, String> {
    if !stick_there() {
        return Err("No WLAN stick found".into());
    }
    // attached before SCAN, so its result event cannot pass unseen
    let mut mon = wlan::Monitor::attach(Path::new(wlan::CTRL)).map_err(|_| "WLAN is not ready yet".to_string())?;
    with_ctrl(|c| {
        c.scan()?;
        let until = Instant::now() + SCAN_WAIT;
        while let Some(l) = mon.next(until) {
            if l.starts_with("CTRL-EVENT-SCAN-RESULTS") || l.starts_with("CTRL-EVENT-SCAN-FAILED") {
                break;
            }
        }
        // not left attached and unread while the table is read: its queue would hold wpa_supplicant's messages
        drop(mon);
        c.bss_list().map_err(|e| e.to_string())
    })
}

/// The longest a scan may take before its results are read anyway.
const SCAN_WAIT: Duration = Duration::from_secs(15);
/// While the list is open it is scanned again this often (seconds).
const RESCAN: f64 = 8.0;
/// A network missing from this many scans in a row leaves the list.
const MISSES: u8 = 2;

/// Saves the networks for the next boot (`save`), unless the card was handed to `oos-data-close close` since the job
/// was admitted (`handed`, drain.rs): then the change holds for this boot only. A save already begun is not stopped.
fn save_unless_closing(handed: &AtomicBool, save: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    if handed.load(Ordering::SeqCst) {
        eprintln!("oos-ui: WLAN networks not written: the card is closing");
        return Err("not written, the card is closing".into());
    }
    save()
}

/// Joins a network and keeps it only if that worked.
fn join(ssid: &[u8], how: How, handed: &AtomicBool) -> Result<String, String> {
    let name = wlan::name(ssid);
    with_ctrl(|c| {
        let (id, new) = match &how {
            How::Saved(id) => (*id, false),
            How::Open => (c.add(ssid, wlan::Key::Open)?, true),
            How::Pass(p) => (c.add(ssid, wlan::Key::Psk(&wlan::psk(p, ssid)))?, true),
            How::Sae(p) => (c.add(ssid, wlan::Key::Sae(p))?, true),
        };
        let wrong = if how == How::Open { "no answer" } else { "wrong password?" };
        c.select(id)?;
        let end = Instant::now() + JOIN_TIMEOUT;
        let done = loop {
            std::thread::sleep(Duration::from_millis(500));
            let st = c.status().map_err(|e| e.to_string())?;
            if st.connected() && st.ssid == ssid {
                break true;
            }
            let gave_up = c.networks().is_ok_and(|v| v.iter().any(|n| n.id == id && n.temp_disabled));
            if gave_up || Instant::now() > end {
                break false;
            }
        };
        // SELECT_NETWORK switched the other saved networks off
        c.enable_all()?;
        if !done {
            if new {
                c.remove(id)?;
            }
            return Err(format!("Could not join {}: {}", name, wrong));
        }
        // the link stands; only the next start would not know the network
        save_unless_closing(handed, || c.save()).map_err(|e| format!("Connected to {}, save: {}", name, e))?;
        Ok(format!("Connected to {}", name))
    })
}

fn forget(id: u32, handed: &AtomicBool) -> Result<String, String> {
    with_ctrl(|c| {
        c.remove(id)?;
        save_unless_closing(handed, || c.save()).map_err(|e| format!("Network removed, save: {}", e))?;
        Ok("Network forgotten".to_string())
    })
}

fn worker(jobs: Receiver<Job>, out: Sender<Report>) {
    loop {
        let (_, l) = link();
        if out.send(Report::Link(l)).is_err() {
            return;
        }
        match jobs.recv_timeout(POLL) {
            Ok(Job::Scan(quiet)) => {
                let _ = out.send(Report::Scan(quiet, scan()));
            }
            Ok(Job::Join(ssid, how, handed)) => {
                let _ = out.send(Report::Done(join(&ssid, how, &handed)));
            }
            Ok(Job::Forget(id, handed)) => {
                let _ = out.send(Report::Done(forget(id, &handed)));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl Ui {
    /// From `step`: the worker's reports; the worker itself starts with the first look at the menu.
    pub(super) fn wlan_poll(&mut self) {
        let in_menu =
            self.menu_open && (self.menu == MenuId::Network || self.pick.is_some_and(|p| p.menu == MenuId::Network));
        if in_menu {
            self.wlan.service.start("wlan", worker);
        }
        // the open list stays fresh
        if self.pick.is_some_and(|p| p.it == Item::WlanNet) && self.now - self.wlan.scanned_at > RESCAN {
            self.wlan_rescan();
        }
        while let Some(r) = self.wlan.service.take() {
            self.wlan_report(r);
        }
    }

    pub(super) fn wlan_report(&mut self, r: Report) {
        match r {
            Report::Link(l) => self.wlan.link = l,
            Report::Scan(quiet, r) => {
                if quiet {
                    self.wlan.scanning = false;
                } else {
                    self.wlan.busy = None;
                }
                self.wlan.scanned_at = self.now;
                match r {
                    Ok(v) => {
                        // keep open rows in place; a long list scrolls (ADR 0006)
                        self.wlan_merge(v);
                        if !quiet && self.menu_open && self.menu == MenuId::Network {
                            self.open_picker(Item::WlanNet);
                        }
                    }
                    Err(e) if !quiet => self.toast(&e),
                    Err(_) => {}
                }
            }
            Report::Done(r) => {
                self.wlan.busy = None;
                self.wlan.saving = false;
                self.toast(r.as_ref().unwrap_or_else(|e| e));
            }
        }
    }

    fn wlan_send(&mut self, j: Job, what: &'static str) {
        let saves = matches!(j, Job::Join(..) | Job::Forget(..));
        if saves && self.closing() {
            return self.toast("Shutting down: WLAN not changed");
        }
        let sent = self.wlan.service.send(j);
        if sent {
            self.wlan.saving |= saves;
            self.wlan.busy = Some(what);
            self.toast(&format!("{} ...", what));
        } else {
            self.toast("WLAN is not ready yet");
        }
    }

    /// A join or forget is out, whose result saves the networks to the card.
    pub(super) fn wlan_saving(&self) -> bool {
        self.wlan.saving
    }

    /// A forget as the page sends it; the tests have no WLAN thread, so one admitted counts as out.
    #[cfg(test)]
    pub(super) fn wlan_forget_for_test(&mut self) {
        self.wlan_send(Job::Forget(0, self.close_handed()), "Forgetting");
        self.wlan.saving |= !self.closing();
    }

    /// Why nothing can be done yet, for a toast.
    fn wlan_blocked(&self) -> Option<&'static str> {
        if self.wlan.busy.is_some() {
            Some("WLAN is busy")
        } else if !self.wlan.link.stick && !self.net.wlan_stick {
            Some("No WLAN stick in the front USB port")
        } else {
            None
        }
    }

    /// Find WLAN networks: the list found before at once, refreshed in the background; a first scan otherwise.
    pub(super) fn wlan_scan(&mut self) {
        if let Some(m) = self.wlan_blocked() {
            return self.toast(m);
        }
        self.wlan_order();
        if self.wlan.nets.is_empty() {
            return self.wlan_send(Job::Scan(false), "Looking for networks");
        }
        self.open_picker(Item::WlanNet);
        self.wlan_rescan();
    }

    /// A scan in the background, unless one runs.
    fn wlan_rescan(&mut self) {
        if self.wlan.scanning || self.wlan.busy.is_some() {
            return;
        }
        self.wlan.scanning = self.wlan.service.send(Job::Scan(true));
        self.wlan.scanned_at = self.now;
    }

    /// Update existing rows and append new names. Open rows keep their indices for `wlan_pick`; otherwise sort by
    /// signal and remove networks missing from `MISSES` consecutive scans.
    pub(super) fn wlan_merge(&mut self, mut v: Vec<Net>) {
        let open = self.pick.is_some_and(|p| p.it == Item::WlanNet);
        let mut out = Vec::new();
        for (old, misses) in std::mem::take(&mut self.wlan.nets).into_iter().zip(std::mem::take(&mut self.wlan.misses))
        {
            if let Some(k) = v.iter().position(|n| n.ssid == old.ssid) {
                out.push((v.remove(k), 0));
            } else {
                out.push((old, misses.saturating_add(1)));
            }
        }
        out.extend(v.into_iter().map(|n| (n, 0)));
        (self.wlan.nets, self.wlan.misses) = out.into_iter().unzip();
        if !open {
            self.wlan_order();
        }
    }

    /// Between openings, discard stale rows and put the strongest networks first again.
    fn wlan_order(&mut self) {
        let mut rows: Vec<_> = std::mem::take(&mut self.wlan.nets)
            .into_iter()
            .zip(std::mem::take(&mut self.wlan.misses))
            .filter(|(_, misses)| *misses < MISSES)
            .collect();
        rows.sort_by_key(|a| std::cmp::Reverse(a.0.signal));
        (self.wlan.nets, self.wlan.misses) = rows.into_iter().unzip();
    }

    pub(super) fn wlan_saved_id(&self, ssid: &[u8]) -> Option<u32> {
        self.wlan.link.saved.iter().find(|n| n.ssid == ssid).map(|n| n.id)
    }

    /// Back from a step of a join: the list of networks again, as it was found.
    pub(super) fn wlan_back_to_list(&mut self) {
        if self.menu_open && self.menu == MenuId::Network {
            self.open_picker(Item::WlanNet);
        }
    }

    /// The list of the scan, then a line for a network that does not show its name.
    pub(super) fn wlan_net_options(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .wlan
            .nets
            .iter()
            .map(|n| {
                let tag = match n.security {
                    _ if self.wlan_saved_id(&n.ssid).is_some() => " \u{b7} saved".to_string(),
                    Security::Open => " \u{b7} open".to_string(),
                    Security::Psk => String::new(),
                    Security::Sae => " \u{b7} WPA3".to_string(),
                    Security::Other(s) => format!(" \u{b7} {}", s),
                };
                format!("{}  {} dBm{}", short(&n.name()), n.signal, tag)
            })
            .collect();
        v.push("Other network ...".into());
        v
    }

    pub(super) fn wlan_forget_options(&self) -> Vec<String> {
        self.wlan.link.saved.iter().map(|n| short(&wlan::name(&n.ssid))).collect()
    }

    /// A line of the scan list was picked.
    pub(super) fn wlan_pick(&mut self, k: usize) {
        self.wlan.pass_sae = None;
        let Some(n) = self.wlan.nets.get(k).cloned() else {
            self.wlan.osk = Some(Osk::new(OskFor::Name));
            return;
        };
        if let Some(id) = self.wlan_saved_id(&n.ssid) {
            return self.wlan_join(n.ssid, How::Saved(id));
        }
        match n.security {
            Security::Open => self.wlan_join(n.ssid, How::Open),
            Security::Psk | Security::Sae => {
                self.wlan.pass_sae = (n.security == Security::Sae).then(|| n.ssid.clone());
                self.wlan.osk = Some(Osk::new(OskFor::Pass(n.ssid)))
            }
            Security::Other(s) => self.toast(&format!("{} networks are not supported", s)),
        }
    }

    /// A password for this network: SAE for one tapped in the list that takes only that, WPA/WPA2 otherwise (a hidden
    /// network too, whose kind the scan does not show).
    fn wlan_pass_how(&self, ssid: &[u8], pass: String) -> How {
        match self.wlan.pass_sae.as_deref() == Some(ssid) {
            true => How::Sae(pass),
            false => How::Pass(pass),
        }
    }

    fn wlan_join(&mut self, ssid: Vec<u8>, how: How) {
        match self.wlan_blocked() {
            Some(m) => self.toast(m),
            None => self.wlan_send(Job::Join(ssid, how, self.close_handed()), "Connecting"),
        }
    }

    pub(super) fn wlan_forget_tap(&mut self) {
        if let Some(m) = self.wlan_blocked() {
            self.toast(m);
        } else if self.wlan.link.saved.is_empty() {
            self.toast("No saved networks");
        } else {
            self.open_picker(Item::WlanForgetNet);
        }
    }

    pub(super) fn wlan_forget_pick(&mut self, k: usize) {
        if let Some(n) = self.wlan.link.saved.get(k) {
            let id = n.id;
            self.wlan_send(Job::Forget(id, self.close_handed()), "Forgetting");
        }
    }

    /// Text rows of the network page.
    pub(super) fn net_value(&self, it: Item) -> String {
        let addr = |n: &str| self.net.ifs.iter().find(|i| i.0 == n).map(|i| i.1.as_str());
        let file = |p: &str| std::fs::read_to_string(p).map(|t| t.trim().to_string()).unwrap_or_default();
        match it {
            Item::NetEth => {
                let link = file("/sys/class/net/eth0/carrier") == "1";
                let speed = self.net.eth.speed.map_or("link up".to_string(), |s| format!("{} Mbit/s", s));
                match (addr("eth0"), link) {
                    (Some(a), true) => format!("{} \u{b7} {}", a, speed),
                    (Some(a), false) => format!("{} \u{b7} no cable", a),
                    (None, true) => "link up, no address yet".into(),
                    (None, false) => "no cable".into(),
                }
            }
            Item::NetMac => Some(file("/sys/class/net/eth0/address")).filter(|m| !m.is_empty()).unwrap_or("-".into()),
            // same as the Remote services page (`remote_value`): the web remote may be switched off
            Item::NetWeb if !self.sys.remote_web => "off".into(),
            Item::NetWeb if self.net.addr.is_empty() => "not connected".into(),
            Item::NetWeb => format!("http://{}:8080", self.net.addr),
            // developer access (docs/ssh.md): no password login, the keys of the image alone; shorter than the line
            // it replaces, so it fits where that one does
            Item::NetPorts if self.ssh_dev() => "SCPI 5555, VXI-11, SSH 22 (image keys only)".into(),
            Item::NetPorts => "SCPI 5555, VXI-11, SSH 22 (password or key)".into(),
            _ => {
                let l = &self.wlan.link;
                if !l.stick {
                    "no stick".into()
                } else if !l.ctrl {
                    "stick found, starting".into()
                } else if l.status.connected() {
                    let ip = if l.status.ip.is_empty() { "waiting for an address" } else { l.status.ip.as_str() };
                    format!("{} \u{b7} {}", short(&wlan::name(&l.status.ssid)), ip)
                } else {
                    format!("not connected ({})", l.status.state.to_lowercase())
                }
            }
        }
    }

    /// Dialog lines of WLAN details.
    pub(super) fn wlan_lines(&self) -> Vec<String> {
        let l = &self.wlan.link;
        let mut d = vec!["WLAN".to_string()];
        if !l.stick {
            d.push("No stick in the front USB port".into());
            d.push("RTL8188EU sticks work, see the documentation".into());
        } else if !l.ctrl {
            d.push("Stick found, starting".into());
        } else if l.status.connected() {
            d.push(format!("Connected to {}", wlan::name(&l.status.ssid)));
            if let Some(s) = l.signal {
                d.push(format!("Signal {} dBm, {} MHz", s, l.status.freq));
            }
            d.push(if l.status.ip.is_empty() {
                "Waiting for an address".to_string()
            } else {
                format!("Address {}", l.status.ip)
            });
        } else {
            d.push(format!("Not connected ({})", l.status.state.to_lowercase()));
        }
        if !l.status.mac.is_empty() {
            d.push(format!("Stick {}", l.status.mac));
        }
        if !l.saved.is_empty() {
            d.push(format!("{} saved network{}", l.saved.len(), if l.saved.len() == 1 { "" } else { "s" }));
        }
        if let Some(b) = self.wlan.busy {
            d.push(format!("{} ...", b));
        }
        d.push("Tap to close".into());
        d
    }
}

/// For pictures of the page in tests.
#[cfg(test)]
pub(super) fn tests_link(ssid: &str, ip: &str) -> Link {
    let status = wlan::parse_status(&format!("wpa_state=COMPLETED\nssid={}\nip_address={}\n", ssid, ip));
    Link { stick: true, ctrl: true, status, ..Link::default() }
}

// ------------------------------------------------------------------ on-screen keyboard

/// What the keyboard is asking for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum OskFor {
    /// the name of a network that does not show it
    Name,
    /// the password of this network
    Pass(Vec<u8>),
    /// the name of a channel
    Label(usize),
    /// the name of a reference
    RefLabel(usize),
    /// the name drawn on the bus
    BusLabel,
    /// the formula of a math channel
    MathExpr(usize),
    /// System > Date and time (time.rs): another NTP server, a POSIX time zone, the clock by hand
    NtpServer,
    Tz,
    DateTime,
    /// System > Network > Remote services > Name and Allowed (remote.rs)
    NetName,
    NetAllow,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Key {
    Ch(char),
    Shift,
    Symbols,
    Del,
    /// the insertion point one character back or on
    Left,
    Right,
    Show,
    Cancel,
    Ok,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
enum Layer {
    #[default]
    Lower,
    Upper,
    Symbols,
}

#[derive(Clone, Debug)]
pub(super) struct Osk {
    what: OskFor,
    pub(super) text: String,
    layer: Layer,
    show: bool,
    /// key chosen with a knob
    focus: usize,
    /// insertion point, in characters from the start (clamped where it is used: tests set `text` directly)
    cursor: usize,
}

/// Longest channel name: it has to fit a narrow card.
const LABEL_MAX: usize = 10;

/// The keyboard is a block of the size its keys were made for, in the middle of a larger screen (`Ui::osk_area`). Its
/// keys, field and lines are placed in the block; `Ui` moves them to the screen when it draws and takes taps.
const OSK_W: i32 = 1024;
const OSK_H: i32 = 600;
const KEY_H: i32 = 76;
const KEY_GAP: i32 = 6;
const KEYS_Y: i32 = 188;
const KEYS_W: i32 = OSK_W - 24;
/// The entry field, and the part of it the text stands in.
const FIELD: Rect = Rect::new(12, 70, OSK_W - 24, 60);
const FIELD_PAD: i32 = 12;

/// `r` of the block placed on the screen at `a`.
fn on(r: Rect, a: Rect) -> Rect {
    Rect::new(a.x + r.x, a.y + r.y, r.w, r.h)
}

/// Evenly wide keys of one row, with the row centred.
fn row(out: &mut Vec<(Rect, Key)>, y: i32, keys: &[(Key, i32)]) {
    let units: i32 = keys.iter().map(|k| k.1).sum();
    let u = (KEYS_W + KEY_GAP) / 10;
    let mut x = (OSK_W - units * u + KEY_GAP) / 2;
    for (k, w) in keys {
        out.push((Rect::new(x, y, w * u - KEY_GAP, KEY_H), *k));
        x += w * u;
    }
}

fn chars(s: &str) -> Vec<(Key, i32)> {
    s.chars().map(|c| (Key::Ch(c), 1)).collect()
}

impl Osk {
    /// The keyboard for the name of channel `c`, with its name so far.
    pub(super) fn for_label(c: usize, now: &str) -> Osk {
        Osk::with_whole_text(OskFor::Label(c), now)
    }

    /// The keyboard for the formula of math channel `k`; the symbols are one layer up.
    pub(super) fn for_expr(k: usize, now: &str) -> Osk {
        Osk::with_whole_text(OskFor::MathExpr(k), now)
    }

    /// The keyboard for the name drawn on the bus.
    pub(super) fn for_bus(now: &str) -> Osk {
        Osk::with_whole_text(OskFor::BusLabel, now)
    }

    /// The keyboard for the name of reference `i`.
    pub(super) fn for_ref(i: usize, now: &str) -> Osk {
        Osk::with_whole_text(OskFor::RefLabel(i), now)
    }

    /// The keyboard for `what`, with the text so far.
    pub(super) fn with_text(what: OskFor, now: &str) -> Osk {
        let mut o = Osk::new(what);
        o.text = now.chars().take(o.max_len()).collect();
        o.cursor = o.text.chars().count();
        o
    }

    /// The keyboard for `what` with all of `now`, not cut to the length the keyboard takes.
    fn with_whole_text(what: OskFor, now: &str) -> Osk {
        let mut o = Osk::new(what);
        o.text = now.to_string();
        o.cursor = o.text.chars().count();
        o
    }

    pub(super) fn new(what: OskFor) -> Osk {
        let show = !matches!(what, OskFor::Pass(_));
        Osk { what, text: String::new(), layer: Layer::Lower, show, focus: 0, cursor: 0 }
    }

    fn max_len(&self) -> usize {
        match self.what {
            OskFor::Name => wlan::SSID_MAX,
            OskFor::Pass(_) => wlan::PASS_LEN.1,
            OskFor::Label(_) | OskFor::RefLabel(_) | OskFor::BusLabel => LABEL_MAX,
            OskFor::MathExpr(_) => oos_dsp::expr::EXPR_MAX,
            OskFor::NtpServer => crate::sysconf::SERVER_MAX,
            OskFor::Tz => crate::clock::TZ_MAX,
            OskFor::DateTime => 19,
            OskFor::NetName => crate::mdns::NAME_MAX,
            OskFor::NetAllow => crate::netacl::ALLOW_MAX,
        }
    }

    fn keys(&self) -> Vec<(Rect, Key)> {
        let rows: [&str; 4] = match self.layer {
            Layer::Lower => ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"],
            Layer::Upper => ["1234567890", "QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"],
            Layer::Symbols => ["!@#$%^&*()", "-_=+[]{}\\|", ";:'\",.<>/", "?~`"],
        };
        let y = |i: i32| KEYS_Y + i * (KEY_H + KEY_GAP);
        let mut v = Vec::new();
        row(&mut v, y(0), &chars(rows[0]));
        row(&mut v, y(1), &chars(rows[1]));
        row(&mut v, y(2), &chars(rows[2]));
        let mut r3 = vec![(Key::Shift, 1)];
        r3.extend(chars(rows[3]));
        r3.push((Key::Del, 2));
        row(&mut v, y(3), &r3);
        row(
            &mut v,
            y(4),
            &[
                (Key::Symbols, 1),
                (Key::Left, 1),
                (Key::Ch(' '), 3),
                (Key::Right, 1),
                (Key::Show, 1),
                (Key::Cancel, 1),
                (Key::Ok, 2),
            ],
        );
        v
    }

    /// Password, or the name of the network, as it stands on the screen.
    fn shown(&self) -> String {
        if self.show {
            self.text.clone()
        } else {
            "*".repeat(self.text.chars().count())
        }
    }

    fn cur(&self) -> usize {
        self.cursor.min(self.text.chars().count())
    }

    /// Byte offset of character `i`.
    fn byte_at(&self, i: usize) -> usize {
        self.text.char_indices().nth(i).map_or(self.text.len(), |(b, _)| b)
    }

    /// The characters of the entry that fit the field, as (first, past the last): the end stays in view, and the
    /// insertion point too when it goes back further, with a few characters before it.
    fn window(&self, f: &Font) -> (usize, usize) {
        let s: Vec<char> = self.shown().chars().collect();
        let fits = |a: usize, b: usize| f.width(&s[a..b].iter().collect::<String>()) <= FIELD.w - 2 * FIELD_PAD - 16;
        let cur = self.cur();
        let mut a = 0;
        while !fits(a, s.len()) {
            a += 1;
        }
        if cur >= a {
            return (a, s.len());
        }
        a = cur.saturating_sub(4);
        let mut b = a;
        while b < s.len() && fits(a, b + 1) {
            b += 1;
        }
        (a, b)
    }

    fn label(&self, k: Key) -> String {
        match k {
            Key::Ch(' ') => "Space".into(),
            Key::Ch(c) => c.to_string(),
            Key::Shift => {
                if self.layer == Layer::Upper {
                    "abc".into()
                } else {
                    "Shift".into()
                }
            }
            Key::Symbols => {
                if self.layer == Layer::Symbols {
                    "abc".into()
                } else {
                    "#+=".into()
                }
            }
            Key::Del => "Delete".into(),
            // drawn as arrows: the font has none
            Key::Left | Key::Right => String::new(),
            Key::Show => {
                if self.show {
                    "Hide".into()
                } else {
                    "Show".into()
                }
            }
            Key::Cancel => "Back".into(),
            Key::Ok => "OK".into(),
        }
    }
}

impl Ui {
    /// A key of a real keyboard while the on-screen keyboard is open (ui/pointer.rs): the characters, Backspace, the
    /// arrows, Enter and Escape. False for a key it does not take.
    pub(super) fn osk_hid_key(&mut self, code: u16, shift: bool) -> bool {
        use crate::hid;
        let k = match code {
            hid::KEY_BACKSPACE => Key::Del,
            hid::KEY_LEFT => Key::Left,
            hid::KEY_RIGHT => Key::Right,
            hid::KEY_ENTER | hid::KEY_KPENTER => Key::Ok,
            hid::KEY_ESC => Key::Cancel,
            c => match hid::char_of(c, shift) {
                Some(ch) => Key::Ch(ch),
                None => return false,
            },
        };
        self.osk_press(k);
        true
    }

    /// The on-screen keyboard open for a name (tests of other modules).
    #[cfg(test)]
    pub(super) fn wlan_open_osk_for_test(&mut self) {
        self.wlan.osk = Some(Osk::new(OskFor::Name));
    }

    /// A key of the keyboard: a tap, or a knob push on the chosen key.
    fn osk_press(&mut self, k: Key) {
        let Some(o) = self.wlan.osk.as_mut() else { return };
        match k {
            Key::Ch(c) => {
                if o.text.chars().count() < o.max_len() {
                    let (i, b) = (o.cur(), o.byte_at(o.cur()));
                    o.text.insert(b, c);
                    o.cursor = i + 1;
                }
                if o.layer == Layer::Upper {
                    o.layer = Layer::Lower;
                }
            }
            Key::Shift => o.layer = if o.layer == Layer::Lower { Layer::Upper } else { Layer::Lower },
            Key::Symbols => o.layer = if o.layer == Layer::Symbols { Layer::Lower } else { Layer::Symbols },
            Key::Del => {
                let i = o.cur();
                if i > 0 {
                    let b = o.byte_at(i - 1);
                    o.text.remove(b);
                    o.cursor = i - 1;
                }
            }
            Key::Left => o.cursor = o.cur().saturating_sub(1),
            Key::Right => o.cursor = (o.cur() + 1).min(o.text.chars().count()),
            Key::Show => o.show = !o.show,
            Key::Cancel => self.osk_back(),
            Key::Ok => self.osk_done(),
        }
        // a layer with fewer keys: the choice stays on the keyboard
        if let Some(o) = self.wlan.osk.as_mut() {
            o.focus = o.focus.min(o.keys().len() - 1);
        }
    }

    /// Back on the keyboard: one step back in a join, never out of it: a password or a hidden name goes back to the
    /// list of networks as it was found. Other keyboards just close.
    fn osk_back(&mut self) {
        let Some(o) = self.wlan.osk.take() else { return };
        if matches!(o.what, OskFor::Pass(_) | OskFor::Name) {
            self.wlan_back_to_list();
        }
    }

    pub(super) fn osk_done(&mut self) {
        let Some(o) = self.wlan.osk.as_ref() else { return };
        match o.what.clone() {
            w @ (OskFor::NtpServer | OskFor::Tz | OskFor::DateTime) => {
                let t = o.text.clone();
                if self.time_osk_done(&w, &t) {
                    self.wlan.osk = None;
                }
            }
            OskFor::NetName => {
                let t = o.text.clone();
                if self.remote_osk_done(&t) {
                    self.wlan.osk = None;
                }
            }
            OskFor::NetAllow => {
                let t = o.text.clone();
                if self.allow_osk_done(&t) {
                    self.wlan.osk = None;
                }
            }
            OskFor::Label(c) => {
                self.m.ch_label[c] = o.text.trim().to_string();
                self.wlan.osk = None;
            }
            OskFor::MathExpr(k) => {
                let t = o.text.trim().to_string();
                // the keyboard stays open on an error: the formula is still there to correct
                if let Some(e) = (!t.is_empty()).then(|| crate::math::parse_expr(&t).err()).flatten() {
                    return self.toast(&e);
                }
                self.m.math_expr[k] = t;
                self.wlan.osk = None;
            }
            OskFor::RefLabel(i) => {
                let t = o.text.trim().to_string();
                if let Some(r) = &mut self.refs[i] {
                    r.label = t;
                }
                self.wlan.osk = None;
            }
            OskFor::BusLabel => {
                self.m.bus.label = crate::model::bus_label(&o.text);
                self.wlan.osk = None;
            }
            OskFor::Name if o.text.is_empty() => self.toast("Enter the name of the network"),
            OskFor::Name => {
                let ssid = o.text.clone().into_bytes();
                self.wlan.osk = Some(Osk::new(OskFor::Pass(ssid)));
            }
            OskFor::Pass(ssid) => {
                let p = o.text.clone();
                // the keyboard asked for a name first: an empty password means an open network
                let hidden = !self.wlan.nets.iter().any(|n| n.ssid == ssid);
                if p.is_empty() && hidden {
                    self.wlan.osk = None;
                    return self.wlan_join(ssid, How::Open);
                }
                if let Some(m) = wlan::pass_problem(&p) {
                    return self.toast(&m);
                }
                self.wlan.osk = None;
                let how = self.wlan_pass_how(&ssid, p);
                self.wlan_join(ssid, how);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn osk_type(&mut self, c: char) {
        self.osk_press(Key::Ch(c));
    }

    #[cfg(test)]
    pub(super) fn osk_ok(&mut self) {
        self.osk_press(Key::Ok);
    }

    /// Where the keyboard block stands on the screen.
    fn osk_area(&self) -> Rect {
        self.scr.rect().center(OSK_W, OSK_H)
    }

    /// Touch while the keyboard is open.
    pub(super) fn osk_tap(&mut self, x: i32, y: i32) {
        let Some(o) = &self.wlan.osk else { return };
        let a = self.osk_area();
        let (x, y) = (x - a.x, y - a.y);
        // a tap into the entry puts the insertion point at the nearest gap between two characters
        if FIELD.contains(x, y) {
            let f = &self.fonts().lb;
            let (a, b) = o.window(f);
            let s: Vec<char> = o.shown().chars().collect();
            let mut gx = FIELD.x + FIELD_PAD;
            let mut at = a;
            for (i, c) in s[a..b].iter().enumerate() {
                let w = f.width(&c.to_string());
                if x < gx + w / 2 {
                    break;
                }
                gx += w;
                at = a + i + 1;
            }
            if let Some(o) = self.wlan.osk.as_mut() {
                o.cursor = at;
            }
            return;
        }
        if let Some((_, k)) = o.keys().into_iter().find(|(r, _)| r.contains(x, y)) {
            self.osk_press(k);
        }
    }

    /// Panel keys while the keyboard is open: any knob moves the choice and takes it with a push, other keys do
    /// nothing.
    pub(super) fn osk_key(&mut self, k: u8) {
        let sub = k & 0x0f;
        if !(0x8..=0xe).contains(&(k >> 4)) || !(0xa..=0xc).contains(&sub) {
            return;
        }
        let Some(o) = self.wlan.osk.as_mut() else { return };
        let keys = o.keys();
        match sub {
            0xc => {
                let key = keys[o.focus.min(keys.len() - 1)].1;
                self.osk_press(key);
            }
            0xa => o.focus = (o.focus + 1) % keys.len(),
            _ => o.focus = (o.focus + keys.len() - 1) % keys.len(),
        }
    }

    pub(super) fn draw_osk(&self, cv: &mut Canvas) {
        let Some(o) = &self.wlan.osk else { return };
        let f = self.fonts();
        cv.fill(self.scr.rect(), DLG_BG);
        let blk = self.osk_area();
        let title = match &o.what {
            OskFor::Name => "Name of the network".to_string(),
            OskFor::Label(c) => format!("Name of CH{} (empty: CH{})", c + 1, c + 1),
            OskFor::RefLabel(i) => format!("Name of R{} (empty: R{})", i + 1, i + 1),
            OskFor::BusLabel => "Name of the bus (empty: I2C)".to_string(),
            OskFor::MathExpr(k) => {
                format!("Formula of M{}: CH1-4, t, pi, sin cos tan sqrt abs ln log exp min max", k + 1)
            }
            OskFor::NtpServer => "NTP server: a name or an address".to_string(),
            OskFor::Tz => "Time zone, POSIX: CET-1CEST,M3.5.0,M10.5.0/3 or <+04>-4 (4 hours east)".to_string(),
            OskFor::DateTime => "Local date and time: 2026-11-11 14:30".to_string(),
            OskFor::NetName => "Name on the network: letters, digits and - (name.local, host name)".to_string(),
            OskFor::NetAllow => "Allowed prefixes: 192.168.1.0/24 fd00::/8 onlink6 (empty: this network)".to_string(),
            OskFor::Pass(s) if self.wlan.nets.iter().any(|n| n.ssid == *s) => format!("Password for {}", wlan::name(s)),
            OskFor::Pass(s) => format!("Password for {} (empty: open network)", wlan::name(s)),
        };
        cv.text_in(&f.lb, on(Rect::new(12, 18, OSK_W - 24, 34), blk), 1, &title, ACCENT);
        let r = on(FIELD, blk);
        cv.framed(r, 6, 1, BTN_BORDER, 5, BG);
        let (a, b) = o.window(&f.lb);
        let s: Vec<char> = o.shown().chars().collect();
        let t: String = s[a..b].iter().collect();
        let tr = r.inset(FIELD_PAD);
        cv.text_in(&f.lb, tr, 0, &t, TEXT);
        // the insertion point: a bar between two characters
        let cx = tr.x + f.lb.width(&s[a..o.cur().clamp(a, b)].iter().collect::<String>());
        let hh = f.lb.size * 60 / 100;
        cv.fill(Rect::new(cx, tr.y + tr.h / 2 - hh, 2, 2 * hh), ACCENT);
        cv.text_in(
            &f.s,
            on(Rect::new(12, 138, OSK_W - 24, 24), blk),
            2,
            &format!("{} / {}", o.text.chars().count(), o.max_len()),
            DIM,
        );
        for (i, (r, k)) in o.keys().into_iter().enumerate() {
            let r = on(r, blk);
            let c = if k == Key::Ok { ACCENT } else { TEXT };
            btn(
                cv,
                r,
                if i == o.focus { mix(DLG_BG, ACCENT, 60) } else { mix(DLG_BG, c, 24) },
                if i == o.focus { ACCENT } else { BTN_BORDER },
            );
            cv.text_in(&f.lb, r, 1, &o.label(k), c);
            if matches!(k, Key::Left | Key::Right) {
                let (mx, my, d) = (r.x + r.w / 2, r.y + r.h / 2, if k == Key::Left { -1 } else { 1 });
                cv.triangle([(mx + d * 10, my), (mx - d * 8, my - 12), (mx - d * 8, my + 12)], c);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Break it catches: a join or forget admitted before a power tap, whose save runs after the drain handed the action
    // on, copying the networks to /oos while `oos-data-close close` runs.
    #[test]
    fn a_wlan_save_after_the_action_was_handed_on_writes_nothing() {
        let mut ui = crate::ui::testkit::demo_ui();
        // what `wlan_send` hands the worker with a join or forget
        let handed = ui.close_handed();
        let mut saved = 0;
        let mut save = || {
            saved += 1;
            Ok(())
        };
        assert_eq!(save_unless_closing(&handed, &mut save), Ok(()));
        // nothing to wait for in the test (no card, no oos-usb): handed on at once, as at the bound
        ui.close_begin(PowerAction::Off);
        assert_eq!(ui.power.action, Some(PowerAction::Off));
        assert!(save_unless_closing(&handed, &mut save).is_err());
        assert_eq!(saved, 1, "the save after the hand-on never ran");
    }

    fn net(name: &str, s: Security) -> Net {
        Net { ssid: name.as_bytes().to_vec(), signal: -50, freq: 2437, security: s }
    }

    #[test]
    fn back_from_a_hidden_name_keeps_an_empty_scan_list() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.open_menu(MenuId::Network);
        ui.wlan.link.stick = true;
        ui.wlan.link.ctrl = true;
        ui.wlan_pick(0);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().what, OskFor::Name);
        ui.osk_press(Key::Cancel);
        assert!(ui.wlan.osk.is_none());
        assert_eq!(ui.pick.map(|p| p.it), Some(Item::WlanNet));
        assert_eq!(ui.options(Item::WlanNet).len(), 1);
    }

    /// Back on the password goes back to the list, as it was found; it does not leave the network page.
    #[test]
    fn back_from_the_password_is_the_list() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.open_menu(MenuId::Network);
        ui.wlan.link.stick = true;
        ui.wlan.nets = vec![net("Labor", Security::Psk), net("Gast", Security::Open)];
        ui.wlan_pick(0);
        ui.close_picker();
        assert_eq!(ui.wlan.osk.as_ref().map(|o| o.what.clone()), Some(OskFor::Pass(b"Labor".to_vec())));
        ui.osk_press(Key::Cancel);
        assert!(ui.wlan.osk.is_none());
        assert_eq!(ui.pick.map(|p| p.it), Some(Item::WlanNet), "back on the list");
        assert_eq!(ui.wlan.nets.len(), 2, "the list is kept");
    }

    /// A scan with more networks than fit on the screen: none is cut off; the picker scrolls by the knob, the bar and
    /// a finger (ADR 0006), and a tap picks the network under it.
    #[test]
    fn a_long_scan_list_scrolls_and_a_tap_picks_what_shows() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.wlan.link.stick = true;
        ui.open_menu(MenuId::Network);
        let nets: Vec<Net> = (0..40).map(|k| net(&format!("Net {k:02}"), Security::Psk)).collect();
        ui.wlan_report(Report::Scan(false, Ok(nets)));
        assert_eq!(ui.menu, MenuId::Pick);
        let shows = |ui: &Ui, k: usize| ui.dlg_layout().unwrap().rows[k].ctrl.w > 0;
        let bar = |ui: &Ui| ui.dlg_layout().unwrap().bar.expect("the list scrolls").0;
        assert!(bar(&ui).needed() && bar(&ui).top() == 0 && shows(&ui, 0) && !shows(&ui, 40));
        // the knob back from the first line wraps to Other network at the end, and the window follows it
        ui.key(0xbb);
        assert_eq!(ui.focus, 40);
        assert!(shows(&ui, 40) && !shows(&ui, 0));
        assert_eq!(bar(&ui).top(), bar(&ui).max());
        // the window stays where it is while the focus moves inside it
        ui.key(0xbb);
        assert_eq!(bar(&ui).top(), bar(&ui).max());
        // a finger drawn down two lines shows two earlier lines; the focus stays on an option that shows
        let (b, area) = ui.dlg_layout().unwrap().bar.unwrap();
        let pitch = b.track.h / b.shown;
        let (x, y) = (area.x + 30, area.y + 10);
        ui.handle(Ev::Touch { id: 0, phase: Phase::Down, x, y });
        ui.handle(Ev::Touch { id: 0, phase: Phase::Move, x, y: y + 2 * pitch + 5 });
        ui.handle(Ev::Touch { id: 0, phase: Phase::Up, x, y: y + 2 * pitch + 5 });
        assert_eq!(bar(&ui).top(), b.max() - 2);
        assert!(shows(&ui, ui.focus));
        // the thumb to the top shows the first network again
        let th = bar(&ui).thumb();
        ui.handle(Ev::Touch { id: 0, phase: Phase::Down, x: th.x + 20, y: th.y + 5 });
        ui.handle(Ev::Touch { id: 0, phase: Phase::Move, x: th.x + 20, y: b.track.y - 100 });
        ui.handle(Ev::Touch { id: 0, phase: Phase::Up, x: th.x + 20, y: b.track.y - 100 });
        assert_eq!(bar(&ui).top(), 0);
        // a tap on the first line picks Net 00, and the first line shows nothing scrolled out
        let first = ui.dlg_layout().unwrap().rows[0].ctrl;
        ui.handle(Ev::Touch { id: 0, phase: Phase::Down, x: first.x + 10, y: first.y + 10 });
        ui.handle(Ev::Touch { id: 0, phase: Phase::Up, x: first.x + 10, y: first.y + 10 });
        assert!(
            matches!(&ui.wlan.osk.as_ref().expect("asks for the password").what, OskFor::Pass(s) if s == b"Net 00")
        );
    }

    fn tap_key(ui: &mut Ui, want: Key) {
        let r = ui
            .wlan
            .osk
            .as_ref()
            .unwrap()
            .keys()
            .into_iter()
            .find(|(_, k)| *k == want)
            .unwrap_or_else(|| panic!("no key {:?}", want))
            .0;
        ui.tap(r.x + 5, r.y + 5);
    }

    /// Through the keys, as a finger would: Shift or the symbols first where the character needs them.
    fn type_text(ui: &mut Ui, t: &str) {
        for c in t.chars() {
            let layer = match c {
                'A'..='Z' => Layer::Upper,
                'a'..='z' | '0'..='9' | ' ' => Layer::Lower,
                _ => Layer::Symbols,
            };
            let now = ui.wlan.osk.as_ref().unwrap().layer;
            if now != layer {
                match (now, layer) {
                    (Layer::Symbols, _) | (_, Layer::Symbols) => tap_key(ui, Key::Symbols),
                    _ => tap_key(ui, Key::Shift),
                }
                if ui.wlan.osk.as_ref().unwrap().layer != layer {
                    tap_key(ui, Key::Shift);
                }
            }
            tap_key(ui, Key::Ch(c));
        }
    }

    #[test]
    fn every_password_character_has_a_key() {
        let o = |l| Osk { what: OskFor::Name, text: String::new(), layer: l, show: true, focus: 0, cursor: 0 };
        let mut seen = std::collections::BTreeSet::new();
        for l in [Layer::Lower, Layer::Upper, Layer::Symbols] {
            for (r, k) in o(l).keys() {
                assert!(r.x >= 0 && r.y >= 0 && r.x + r.w <= PANEL_W && r.y + r.h <= PANEL_H, "{:?} {:?}", l, r);
                if let Key::Ch(c) = k {
                    seen.insert(c);
                }
            }
        }
        assert_eq!(seen.into_iter().collect::<String>(), (' '..='~').collect::<String>());
    }

    #[test]
    fn keys_do_not_overlap() {
        let v = Osk::new(OskFor::Name).keys();
        for (i, a) in v.iter().enumerate() {
            for b in &v[i + 1..] {
                assert!(!overlaps(a.0, b.0), "{:?} {:?}", a, b);
            }
        }
    }

    #[test]
    fn typing_a_password() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.wlan.osk = Some(Osk::new(OskFor::Pass(b"Labor".to_vec())));
        type_text(&mut ui, "aB3 #x");
        let o = ui.wlan.osk.as_ref().unwrap();
        assert_eq!(o.text, "aB3 #x");
        assert_eq!(o.shown(), "******");
        // too short: stays open with a message
        let ok = o.keys().into_iter().find(|(_, k)| *k == Key::Ok).unwrap().0;
        ui.tap(ok.x + 5, ok.y + 5);
        assert!(ui.wlan.osk.is_some());
        assert!(ui.toast.as_ref().is_some_and(|t| t.0.contains("8 to 63")));
    }

    #[test]
    fn entry_stops_at_the_limit_and_del_is_safe() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.wlan.osk = Some(Osk::new(OskFor::Name));
        ui.osk_press(Key::Del);
        for _ in 0..40 {
            ui.osk_press(Key::Ch('z'));
        }
        assert_eq!(ui.wlan.osk.as_ref().unwrap().text.len(), wlan::SSID_MAX);
    }

    #[test]
    fn arrows_fix_a_typo_without_deleting_the_rest() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.wlan.osk = Some(Osk::new(OskFor::Pass(b"Labor".to_vec())));
        type_text(&mut ui, "abxdef");
        // back to the x, out with it, the c in its place
        for _ in 0..3 {
            tap_key(&mut ui, Key::Left);
        }
        tap_key(&mut ui, Key::Del);
        type_text(&mut ui, "c");
        assert_eq!(ui.wlan.osk.as_ref().unwrap().text, "abcdef");
        // the ends hold
        for _ in 0..10 {
            tap_key(&mut ui, Key::Left);
        }
        tap_key(&mut ui, Key::Del);
        type_text(&mut ui, "0");
        for _ in 0..10 {
            tap_key(&mut ui, Key::Right);
        }
        type_text(&mut ui, "9");
        assert_eq!(ui.wlan.osk.as_ref().unwrap().text, "0abcdef9");
        // a full entry takes nothing in the middle either
        let o = ui.wlan.osk.as_mut().unwrap();
        o.text = "z".repeat(o.max_len());
        o.cursor = 3;
        tap_key(&mut ui, Key::Ch('a'));
        assert!(!ui.wlan.osk.as_ref().unwrap().text.contains('a'));
    }

    #[test]
    fn a_tap_into_the_entry_moves_the_insertion_point() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.wlan.osk = Some(Osk::for_label(0, "abcd"));
        assert_eq!(ui.wlan.osk.as_ref().unwrap().cur(), 4);
        let f = &ui.fonts().lb;
        let x = FIELD.x + FIELD_PAD + f.width("ab") + 1;
        ui.tap(x, FIELD.y + FIELD.h / 2);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().cur(), 2);
        ui.tap(FIELD.x + 2, FIELD.y + FIELD.h / 2);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().cur(), 0);
        ui.tap(FIELD.x + FIELD.w - 3, FIELD.y + FIELD.h / 2);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().cur(), 4);
    }

    #[test]
    fn a_long_entry_keeps_the_insertion_point_in_view() {
        let ui = crate::ui::testkit::demo_ui();
        let f = &ui.fonts().lb;
        let mut o = Osk::new(OskFor::Pass(b"Labor".to_vec()));
        o.show = true;
        o.text = (0..63).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        for cur in [63, 40, 5, 0] {
            o.cursor = cur;
            let (a, b) = o.window(f);
            assert!(a <= cur && cur <= b, "{} not in {}..{}", cur, a, b);
            let t: String = o.text.chars().skip(a).take(b - a).collect();
            assert!(f.width(&t) <= FIELD.w - 2 * FIELD_PAD, "{}", cur);
        }
        // at the end: the end of the entry is what shows, as before
        o.cursor = 63;
        assert_eq!(o.window(f).1, 63);
    }

    #[test]
    fn knobs_reach_every_key() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.wlan.osk = Some(Osk::new(OskFor::Name));
        let n = ui.wlan.osk.as_ref().unwrap().keys().len();
        for _ in 0..n {
            ui.key(0xba);
        }
        assert_eq!(ui.wlan.osk.as_ref().unwrap().focus, 0);
        ui.key(0xbb);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().focus, n - 1);
        // the last key is OK; an empty name gets a message, not a crash
        ui.key(0xbc);
        assert!(ui.wlan.osk.is_some());
        // other panel keys do nothing here
        ui.key(0x0f);
        assert!(!ui.menu_open);
        // the symbols layer has fewer keys: the choice follows
        let o = ui.wlan.osk.as_mut().unwrap();
        o.focus = n - 1;
        o.layer = Layer::Symbols;
        let s = o.keys().len();
        ui.osk_press(Key::Show);
        assert!(ui.wlan.osk.as_ref().unwrap().focus < s);
    }

    #[test]
    fn scan_list_and_the_way_to_each_network() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.open_menu(MenuId::Network);
        ui.wlan.link.stick = true;
        ui.wlan.link.saved = vec![Saved { id: 7, ssid: b"Bekannt".to_vec(), temp_disabled: false, disabled: false }];
        let list = vec![
            net("Labor", Security::Psk),
            net("Gast", Security::Open),
            net("Neu", Security::Sae),
            net("Bekannt", Security::Psk),
        ];
        ui.wlan_report(Report::Scan(false, Ok(list)));
        assert_eq!(ui.menu, MenuId::Pick);
        let o = ui.options(Item::WlanNet);
        assert_eq!(o.len(), 5);
        assert!(
            o[1].ends_with("open") && o[2].ends_with("WPA3") && o[3].ends_with("saved") && o[4].starts_with("Other")
        );
        // password network: the keyboard, and the menu is back underneath
        ui.activate(Item::PickOpt(0));
        assert_eq!(ui.menu, MenuId::Network);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().what, OskFor::Pass(b"Labor".to_vec()));
        ui.wlan.osk = None;
        // WPA3 only: the password too
        ui.wlan_pick(2);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().what, OskFor::Pass(b"Neu".to_vec()));
        ui.wlan.osk = None;
        // not supported: says so
        ui.wlan.nets[2].security = Security::Other("enterprise");
        ui.wlan_pick(2);
        assert!(ui.wlan.osk.is_none());
        assert!(ui.toast.as_ref().is_some_and(|t| t.0.contains("enterprise")));
        // a hidden network: name first, then the password
        ui.wlan_pick(4);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().what, OskFor::Name);
        type_text(&mut ui, "Versteckt");
        ui.osk_press(Key::Ok);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().what, OskFor::Pass(b"Versteckt".to_vec()));
        // a worker that is not running (host): a message, no crash
        ui.osk_press(Key::Ok);
        assert!(ui.wlan.osk.is_none());
    }

    /// Break it catches: a WPA3-only network joined with a derived WPA2 key, which its access point refuses.
    #[test]
    fn a_wpa3_only_network_joins_with_sae() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.wlan.link.stick = true;
        ui.wlan.nets = vec![net("Labor", Security::Psk), net("Neu", Security::Sae)];
        ui.wlan_pick(1);
        assert_eq!(ui.wlan.osk.as_ref().unwrap().what, OskFor::Pass(b"Neu".to_vec()));
        // a scan while the password is typed drops the network: still SAE
        ui.wlan.nets.truncate(1);
        assert_eq!(ui.wlan_pass_how(b"Neu", "geheim12".into()), How::Sae("geheim12".into()));
        ui.wlan_pick(0);
        assert_eq!(ui.wlan_pass_how(b"Labor", "geheim12".into()), How::Pass("geheim12".into()));
        assert_eq!(ui.wlan_pass_how(b"Versteckt", "geheim12".into()), How::Pass("geheim12".into()));
    }

    #[test]
    fn forget_needs_a_saved_network() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.open_menu(MenuId::Network);
        ui.wlan.link.stick = true;
        ui.wlan_forget_tap();
        assert_eq!(ui.menu, MenuId::Network);
        ui.wlan.link.saved = vec![Saved { id: 1, ssid: b"A".to_vec(), temp_disabled: false, disabled: false }];
        ui.wlan_forget_tap();
        assert_eq!(ui.menu, MenuId::Pick);
        assert_eq!(ui.options(Item::WlanForgetNet), ["A"]);
    }

    #[test]
    fn network_page_says_what_is_there() {
        let mut ui = crate::ui::testkit::demo_ui();
        // the box is as wide as what it shows: its middle, not a fixed place
        let n = ui.net_box();
        ui.tap(n.x + n.w / 2, n.y + n.h / 2);
        assert!(ui.menu_open && ui.menu == MenuId::Network);
        assert_eq!(ui.value(Item::NetWeb), "not connected");
        assert_eq!(ui.net_value(Item::NetWlan), "no stick");
        (ui.net.addr, ui.net.iface) = ("192.168.177.64".into(), "eth0".into());
        ui.net.ifs = vec![("eth0".into(), "192.168.177.64".into())];
        assert_eq!(ui.value(Item::NetWeb), "http://192.168.177.64:8080");
        assert!(ui.net_value(Item::NetEth).starts_with("192.168.177.64"));
        ui.wlan.link = Link { stick: true, ctrl: true, ..Link::default() };
        ui.wlan.link.status = wlan::parse_status(
            "wpa_state=COMPLETED\nssid=Ein sehr langer Netzname mit 32 Z\nip_address=192.168.100.200\n",
        );
        // the longest line fits its row
        let d = ui.dlg_layout().unwrap();
        let row = d.rows.iter().find(|r| r.it == Item::NetWlan).unwrap();
        assert!(ui.fonts().m.width(&ui.net_value(Item::NetWlan)) <= row.ctrl.w, "{}", ui.net_value(Item::NetWlan));
        let n = ui.net_box();
        ui.tap(n.x + n.w / 2, n.y + n.h / 2);
        assert!(!ui.menu_open, "a second tap on the box closes its page");
    }

    #[test]
    fn hardware_network_fallback_names_ssh_instead_of_telnet() {
        let ui = crate::ui::testkit::demo_ui();
        let ports = ui.net_value(Item::NetPorts);
        // oos-ssh takes the password and trusted keys (docs/network.md 7), not only a key
        assert!(ports.contains("SSH 22 (password or key)"));
        assert!(!ports.contains("telnet"));
    }

    #[test]
    fn status_lines() {
        let mut ui = crate::ui::testkit::demo_ui();
        assert!(ui.wlan_lines()[1].starts_with("No stick"));
        ui.wlan.link = Link { stick: true, ctrl: true, signal: Some(-55), ..Link::default() };
        ui.wlan.link.status = wlan::parse_status(
            "wpa_state=COMPLETED\nssid=Labor\nip_address=10.0.0.7\nfreq=2437\naddress=00:11:22:33:44:55\n",
        );
        let l = ui.wlan_lines();
        assert_eq!(l[1], "Connected to Labor");
        assert!(l.iter().any(|x| x.contains("10.0.0.7")) && l.iter().any(|x| x.contains("-55 dBm")));
    }

    /// The page takes the stick from the look of the top bar, not from the computer the test runs on (#661).
    #[test]
    fn a_stick_seen_by_the_look_is_not_blocked() {
        let mut ui = crate::ui::testkit::demo_ui();
        assert_eq!(ui.wlan_blocked(), Some("No WLAN stick in the front USB port"));
        ui.net.wlan_stick = true;
        assert_eq!(ui.wlan_blocked(), None);
    }

    /// Scans merge: a network missing once stays, missing twice it goes; strongest first.
    #[test]
    fn scans_merge_and_stay_sorted() {
        let mut ui = crate::ui::testkit::demo_ui();
        let n =
            |name: &str, signal| Net { ssid: name.as_bytes().to_vec(), signal, freq: 2412, security: Security::Psk };
        ui.wlan_merge(vec![n("A", -70), n("B", -40)]);
        ui.wlan_merge(vec![n("C", -55), n("A", -30)]);
        let names = |ui: &Ui| ui.wlan.nets.iter().map(|x| x.name()).collect::<Vec<_>>();
        assert_eq!(names(&ui), ["A", "B", "C"], "B missed once: it stays");
        ui.wlan_merge(vec![n("C", -55), n("A", -30)]);
        assert_eq!(names(&ui), ["A", "C"], "B missed twice: it goes");
        ui.wlan_merge(vec![]);
        assert_eq!(names(&ui), ["A", "C"], "one empty scan empties nothing");
    }

    #[test]
    fn open_scan_rows_keep_their_indices_until_the_picker_closes() {
        let mut ui = crate::ui::testkit::demo_ui();
        let n = |name: &str, signal| Net { signal, ..net(name, Security::Psk) };
        let names = |ui: &Ui| ui.wlan.nets.iter().map(Net::name).collect::<Vec<_>>();
        ui.open_menu(MenuId::Network);
        ui.wlan_report(Report::Scan(false, Ok(vec![n("A", -30), n("B", -70)])));
        assert_eq!(names(&ui), ["A", "B"]);
        for _ in 0..3 {
            ui.wlan_report(Report::Scan(true, Ok(vec![n("C", -20), n("B", -40)])));
            assert_eq!(names(&ui), ["A", "B", "C"], "missing rows stay; new rows append");
        }
        assert_eq!(ui.wlan.nets[1].signal, -40, "existing rows still update");
        ui.wlan_pick(1);
        assert!(matches!(ui.wlan.osk.as_ref().map(|o| &o.what), Some(OskFor::Pass(ssid)) if ssid == b"B"));
        ui.close_picker();
        ui.wlan.link.stick = true;
        ui.wlan_scan();
        assert_eq!(names(&ui), ["C", "B"], "reopening prunes and sorts again");
    }

    /// Find WLAN networks with a list found before: the list at once, a scan in the background; a background scan
    /// opens nothing by itself.
    #[test]
    fn the_list_found_before_shows_at_once() {
        let mut ui = crate::ui::testkit::demo_ui();
        ui.open_menu(MenuId::Network);
        ui.wlan.link.stick = true;
        ui.wlan_report(Report::Scan(false, Ok(vec![net("Labor", Security::Psk), net("Gast", Security::Open)])));
        ui.close_picker();
        ui.wlan_scan();
        assert_eq!(ui.pick.map(|p| p.it), Some(Item::WlanNet));
        assert_eq!(ui.options(Item::WlanNet).len(), 3);
        ui.close_picker();
        ui.wlan_report(Report::Scan(true, Ok(vec![net("Neu", Security::Psk)])));
        assert_eq!(ui.menu, MenuId::Network, "a background scan opens no list");
        assert_eq!(ui.wlan.nets.len(), 3);
    }

    /// Whatever arrives on the touch panel and the knobs, with hostile names on the list.
    #[test]
    fn random_input() {
        let mut ui = crate::ui::testkit::demo_ui();
        let mut cv = Canvas::new(PANEL_W, PANEL_H);
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        ui.wlan.link.stick = true;
        let mut names = vec![net("Küche 🏠", Security::Psk), net("Gast", Security::Open)];
        names.push(Net { ssid: vec![0xff; 32], signal: -90, freq: 2412, security: Security::Psk });
        names.push(Net {
            ssid: b"\n\t\x1b[2J%s%n".to_vec(),
            signal: -91,
            freq: 2412,
            security: Security::Other("WEP"),
        });
        for i in 0..40_000 {
            if ui.wlan.osk.is_none() {
                ui.open_menu(MenuId::Network);
                ui.wlan_report(Report::Scan(false, Ok(names.clone())));
                let k = next() as usize % (names.len() + 1);
                ui.activate(Item::PickOpt(k));
                ui.wlan.busy = None;
            }
            match next() % 5 {
                0 => ui.key([0xba, 0xbb, 0xbc, 0xaa, 0xab, 0xac, 0x0f, key::NAV_FWD][next() as usize % 8]),
                _ => ui.tap((next() % PANEL_W as u64) as i32, (next() % PANEL_H as u64) as i32),
            }
            ui.dialog = None;
            ui.power.open = false;
            if i % 500 == 0 {
                ui.render(&mut cv);
            }
        }
    }

    /// Against a real wpa_supplicant, `oos-wlan` and access points on simulated radios: tools/wlan-sim.sh runs this
    /// inside a virtual machine. Nothing here runs in a normal `cargo test`.
    #[test]
    #[ignore]
    fn live_radio() {
        let conf = Path::new(wlan::DATA).join(wlan::SAVED_CONF);
        let wait = |what: &str, secs: u64, f: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(secs);
            while !f() {
                assert!(Instant::now() < end, "timed out: {}", what);
                std::thread::sleep(Duration::from_millis(250));
            }
            println!("ok: {}", what);
        };
        wait("control socket", 40, &|| link().1.ctrl);
        // kills wpa_supplicant; oos-wlan starts it again from its file in RAM
        let restart_supplicant = || {
            let pid = std::fs::read_to_string("/run/wpa_supplicant.pid").unwrap();
            std::process::Command::new("kill").args(["-9", pid.trim()]).status().unwrap();
            let _ = std::fs::remove_file(wlan::CTRL);
            std::thread::sleep(Duration::from_secs(3));
            wait("control socket after the restart", 40, &|| link().1.ctrl);
        };

        let nets = scan().unwrap();
        println!("scan: {:?}", nets);
        let find = |n: &str| {
            nets.iter().find(|x| x.ssid == n.as_bytes()).unwrap_or_else(|| panic!("{} not in the scan", n)).clone()
        };
        assert_eq!(find("OOS-Test").security, Security::Psk);
        assert_eq!(find("OOS-Open").security, Security::Open);
        for n in ["OOS-WPA3", "OOS-WPA3-HP", "OOS-WPA3-EXT"] {
            assert_eq!(find(n).security, Security::Sae, "{}", n);
        }
        assert!(!nets.iter().any(|x| x.ssid == b"OOS-Hidden"));

        let open = AtomicBool::new(false);
        let e = join(b"OOS-Test", How::Pass("wrong-password".into()), &open).unwrap_err();
        println!("wrong password: {}", e);
        assert!(e.contains("wrong password"), "{}", e);
        assert!(link().1.saved.is_empty(), "a failed join must not stay");
        let saved = || std::fs::read_to_string(&conf).unwrap_or_else(|e| panic!("{}: {}", conf.display(), e));
        assert!(!conf.exists(), "a failed join must not be saved");

        // a password with the characters that would break a quoted file
        assert_eq!(join(b"OOS-Test", How::Pass("se\"cr#t p\\ss".into()), &open).unwrap(), "Connected to OOS-Test");
        let st = link().1;
        assert!(st.status.connected() && st.signal.is_some(), "{:?}", st);
        wait("address over DHCP", 30, &|| link().1.status.ip.starts_with("192.168.50."));
        let file = saved();
        println!("{}", file.replace(&wlan::hex(&wlan::psk("se\"cr#t p\\ss", b"OOS-Test")), "<the key>"));
        assert!(file.contains(&wlan::hex(&wlan::psk("se\"cr#t p\\ss", b"OOS-Test"))));
        assert!(!file.contains("cr#t"), "the password itself must not be stored");

        // a second network, then back to the first without a password
        assert_eq!(join(b"OOS-Open", How::Open, &open).unwrap(), "Connected to OOS-Open");
        let l = link().1;
        assert_eq!(l.saved.len(), 2);
        assert!(l.saved.iter().all(|n| !n.disabled), "{:?}", l.saved);
        let id = l.saved.iter().find(|n| n.ssid == b"OOS-Test").unwrap().id;
        assert_eq!(join(b"OOS-Test", How::Saved(id), &open).unwrap(), "Connected to OOS-Test");

        // WPA3 only, and hash-to-element only: SAE, protected management frames, both PWE methods. A " and a # after
        // it in the password: a quoted line would lose the rest, so wpa_supplicant writes it in hex
        // (build-wlan-tools.sh)
        let pass = "w\"pa3#only pass";
        let e = join(b"OOS-WPA3", How::Sae("wrong-password".into()), &open).unwrap_err();
        assert!(e.contains("wrong password"), "{}", e);
        assert_eq!(link().1.saved.len(), 2, "a failed join must not stay");
        assert_eq!(join(b"OOS-WPA3", How::Sae(pass.into()), &open).unwrap(), "Connected to OOS-WPA3");
        let file = saved();
        assert!(
            file.contains("sae_pwe=2\n") && file.contains(&format!("sae_password={}\n", wlan::hex(pass.as_bytes())))
        );
        assert!(file.contains("key_mgmt=SAE SAE-EXT-KEY\n") && file.contains("ieee80211w=2\n"), "{}", file);
        // read back by a restarted wpa_supplicant with only this network enabled: a password that came back wrong
        // could not join
        let ctrl = Ctrl::open(Path::new(wlan::CTRL)).unwrap();
        for n in link().1.saved.iter().filter(|n| n.ssid != b"OOS-WPA3") {
            assert_eq!(ctrl.ask(&format!("DISABLE_NETWORK {}", n.id)).unwrap().trim(), "OK");
        }
        ctrl.save().unwrap();
        drop(ctrl);
        restart_supplicant();
        wait("OOS-WPA3 joined again from the file", 40, &|| {
            let s = link().1.status;
            s.connected() && s.ssid == b"OOS-WPA3"
        });
        let ctrl = Ctrl::open(Path::new(wlan::CTRL)).unwrap();
        ctrl.enable_all().unwrap();
        ctrl.save().unwrap();
        drop(ctrl);
        let id = link().1.saved.iter().find(|n| n.ssid == b"OOS-WPA3").unwrap().id;
        forget(id, &open).unwrap();
        assert!(!saved().contains(&wlan::hex(pass.as_bytes())));
        // hunting and pecking only, and SAE-EXT-KEY only
        for (name, pass) in [("OOS-WPA3-HP", "hunt-and-peck"), ("OOS-WPA3-EXT", "extended-key")] {
            assert_eq!(join(name.as_bytes(), How::Sae(pass.into()), &open).unwrap(), format!("Connected to {}", name));
            let id = link().1.saved.iter().find(|n| n.ssid == name.as_bytes()).unwrap().id;
            forget(id, &open).unwrap();
        }
        assert_eq!(link().1.saved.len(), 2);

        // a hidden network by name
        assert_eq!(join(b"OOS-Hidden", How::Pass("hidden-pass".into()), &open).unwrap(), "Connected to OOS-Hidden");
        assert_eq!(link().1.saved.len(), 3);
        // this one has no DHCP server: oos-wlan has to go on all the same, which the steps below need
        wait("oos-wlan on the network without DHCP", 15, &|| {
            std::fs::read_to_string("/tmp/oos-wlan.log").is_ok_and(|t| t.contains("joined OOS-Hidden"))
        });
        std::thread::sleep(Duration::from_secs(5));

        // forgetting the current one
        let id = link().1.saved.iter().find(|n| n.ssid == b"OOS-Hidden").unwrap().id;
        forget(id, &open).unwrap();
        assert_eq!(link().1.saved.len(), 2);
        // wpa_supplicant writes a printable SSID in quotes
        assert!(saved().contains("ssid=\"OOS-Test\"") && !saved().contains("ssid=\"OOS-Hidden\""));
        wait("back on a saved network by itself", 40, &|| link().1.status.connected());

        // wpa_supplicant dies: oos-wlan starts it again and the saved network comes back
        restart_supplicant();
        wait("restart and rejoin", 40, &|| link().1.status.connected());
        wait("address after the restart", 30, &|| link().1.status.ip.starts_with("192.168.50."));
        println!("LIVE RADIO TEST PASSED");
    }

    #[test]
    fn pictures() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-shots");
        let _ = std::fs::create_dir_all(&dir);
        let shot = |ui: &mut Ui, n: &str| {
            let mut cv = Canvas::new(PANEL_W, PANEL_H);
            ui.render(&mut cv);
            let _ = crate::store::write(&dir.join(n), &crate::store::png_of(&cv));
        };
        let mut ui = crate::ui::testkit::demo_ui();
        ui.wlan.link.stick = true;
        ui.open_menu(MenuId::Utility);
        shot(&mut ui, "wlan-0-system.png");
        ui.open_menu(MenuId::Network);
        shot(&mut ui, "wlan-1-menu.png");
        let list = vec![
            net("Labor", Security::Psk),
            net("Gast", Security::Open),
            net("Ein sehr langer Netzname mit 32 Zeichen", Security::Psk),
            net("Neu", Security::Sae),
        ];
        let mut many = list.clone();
        for i in 0..30 {
            many.push(net(&format!("Nachbar {}", i), Security::Psk));
        }
        ui.wlan_report(Report::Scan(false, Ok(many)));
        assert_eq!(ui.options(Item::WlanNet).len(), 35, "every network and Other network, none cut off");
        let d = ui.dlg_layout().unwrap();
        assert!(d.bar.is_some_and(|(b, _)| b.needed()), "a list longer than the screen scrolls");
        assert!(
            d.r.y >= 0 && d.r.y + d.r.h <= PANEL_H && d.rows.iter().all(|r| r.ctrl.y + r.ctrl.h <= d.r.y + d.r.h),
            "{:?}",
            d.r
        );
        shot(&mut ui, "wlan-2-many.png");
        ui.close_picker();
        ui.wlan_report(Report::Scan(false, Ok(list)));
        shot(&mut ui, "wlan-2-list.png");
        ui.close_picker();
        ui.wlan.osk = Some(Osk::new(OskFor::Pass(b"Labor".to_vec())));
        ui.wlan.nets.truncate(1);
        type_text(&mut ui, "geheim");
        shot(&mut ui, "wlan-3-keys.png");
        ui.osk_press(Key::Symbols);
        ui.osk_press(Key::Show);
        shot(&mut ui, "wlan-4-symbols.png");
    }
}
