// Copyright (C) 2026 OOS contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! System > Network > Remote services > SSH settings (docs/network.md 7): the server's state, password login, the
//! generated password on demand, the host key, and the trusted keys (imported from a USB stick, listed, removed).
//! The switch for SSH itself stands with the other services (ui/remote.rs). `crate::ssh` has the files and the rules.

use super::menu_text::on_off;
use super::*;
use crate::ssh::{self, Keys};

/// Keys listed in the dialog; the rest is counted.
const LIST_SHOWN: usize = 10;
/// Developer access (docs/ssh.md): what the switches and the keys rows answer.
pub(super) const DEV_SET: &str = "Developer SSH: on at every start, image keys only, set by the image";
const DEV_KEYS: &str = "Developer SSH: the trusted keys are the image's, read-only";
const DEV_PASS: &str = "Developer SSH: no password login, image keys only";
/// The Remote services row of SSH with developer access, drawn as text (`ssh_fixed`): also the mark of an image that
/// keeps it.
pub(super) const DEV_ROW: &str = "Developer SSH \u{2014} image keys only";
/// The Password login row with developer access, drawn as text.
const DEV_PASSWORD_ROW: &str = "off: image keys only";

pub(super) struct SshUi {
    /// the SSH folder; none in host tests and before `set_ssh_dir`
    pub dir: Option<std::path::PathBuf>,
    /// developer access (`set_ssh_dev`): the folder of the image's trusted keys, read only
    pub dev_keys: Option<std::path::PathBuf>,
    /// where the USB stick is mounted
    pub stick: std::path::PathBuf,
    pub keys: Vec<ssh::Key>,
    pub state: String,
    pub host_fp: Option<String>,
    /// when the files were last read (`Ui::now`); None: read at the next poll
    read_at: Option<f64>,
}

impl Default for SshUi {
    fn default() -> Self {
        SshUi {
            dir: None,
            dev_keys: None,
            stick: "/mnt/usb".into(),
            keys: Vec::new(),
            state: String::new(),
            host_fp: None,
            read_at: None,
        }
    }
}

impl Ui {
    /// The SSH folder (main.rs, on the unit).
    pub fn set_ssh_dir(&mut self, d: std::path::PathBuf) {
        self.ssh.dir = Some(d);
        self.ssh.read_at = None;
    }

    /// Developer access (main.rs, `ssh::dev_access`): SSH is on whatever the switches say, for the image's trusted keys
    /// in `keys_dir` only, which the page lists and never changes.
    pub fn set_ssh_dev(&mut self, keys_dir: std::path::PathBuf) {
        self.ssh.dev_keys = Some(keys_dir);
        self.ssh.read_at = None;
    }

    pub(super) fn ssh_dev(&self) -> bool {
        self.ssh.dev_keys.is_some()
    }

    /// The rows of switches that developer access fixes (the SSH switch, Password login): drawn as a line of text, their
    /// value (`menu_dialog::ctl`), not as the switch of the setting saved on the card, which says nothing about them.
    pub(super) fn ssh_fixed(&self, it: Item) -> bool {
        self.ssh_dev() && matches!(it, Item::RemSsh | Item::SshPassword)
    }

    /// Reads the keys, the state and the host key again once a second while one of the two pages is open: the script
    /// changes the state, `ssh-copy-id` the keys. The network the scope is on for Allowed too (ui/remote.rs).
    pub(super) fn ssh_poll(&mut self) {
        let open = self.menu_open && matches!(self.menu_root(), MenuId::Ssh | MenuId::Remote);
        if !open || self.ssh.read_at.is_some_and(|t| self.now - t < 1.0) {
            return;
        }
        self.allow_lan_read();
        self.ssh_read();
    }

    fn ssh_read(&mut self) {
        self.ssh.read_at = Some(self.now);
        let Some(d) = self.ssh.dir.clone() else { return };
        let kd = self.ssh.dev_keys.clone().unwrap_or_else(|| d.clone());
        match Keys::load(&kd) {
            Ok(k) => self.ssh.keys = k.keys(),
            Err(e) => eprintln!("oos-ui: {}: {}", kd.join(ssh::KEYS_FILE).display(), e),
        }
        self.ssh.state = ssh::state();
        self.ssh.host_fp = ssh::host_fingerprint(&d);
    }

    pub(super) fn ssh_items(&self) -> Vec<Item> {
        vec![
            Item::SshState,
            Item::SshPassword,
            Item::SshShowPass,
            Item::SshHostKey,
            Item::SshKeys,
            Item::SshKeyList,
            Item::SshImport,
            Item::SshRemove,
        ]
    }

    pub(super) fn ssh_kind(it: Item) -> Option<Kind> {
        match it {
            Item::SshPassword => Some(Kind::Choice),
            Item::SshShowPass | Item::SshKeyList | Item::SshImport | Item::SshRemove => Some(Kind::Action),
            _ => None,
        }
    }

    pub(super) fn ssh_text(it: Item) -> bool {
        matches!(it, Item::SshState | Item::SshHostKey | Item::SshKeys)
    }

    pub(super) fn ssh_label(it: Item) -> Option<&'static str> {
        Some(match it {
            Item::Open(MenuId::Ssh) => "SSH settings",
            Item::SshState => "State",
            Item::SshPassword => "Password login",
            Item::SshShowPass => "Show password",
            Item::SshHostKey => "Host key",
            Item::SshKeys => "Trusted keys",
            Item::SshKeyList => "List keys",
            Item::SshImport => "Import keys from USB",
            Item::SshRemove => "Remove a key",
            _ => return None,
        })
    }

    pub(super) fn ssh_value(&self, it: Item) -> Option<String> {
        let s = &self.ssh;
        Some(match it {
            Item::SshState if !self.sys.remote_ssh && !self.ssh_dev() => "off".into(),
            Item::SshState if s.state.is_empty() => "not started".into(),
            Item::SshState => s.state.clone(),
            Item::SshPassword if self.ssh_dev() => DEV_PASSWORD_ROW.into(),
            Item::SshPassword => on_off(self.sys.ssh_password),
            Item::SshHostKey => {
                s.host_fp.as_ref().map_or("not made yet".into(), |f| format!("{}\u{2026}", &f[..f.len().min(19)]))
            }
            Item::SshKeys if s.keys.is_empty() => "none".into(),
            Item::SshKeys => s.keys.len().to_string(),
            Item::SshRemoveKey => String::new(),
            _ => return None,
        })
    }

    pub(super) fn ssh_options(&self, it: Item) -> Option<Vec<String>> {
        match it {
            Item::SshPassword => Some(vec!["Off".into(), "On".into()]),
            Item::SshRemoveKey => Some(self.ssh.keys.iter().map(|k| k.label()).collect()),
            _ => None,
        }
    }

    /// Password login on or off; off only while a trusted key is there.
    pub(super) fn ssh_adjust(&mut self, it: Item, _d: i32) -> bool {
        if it != Item::SshPassword {
            return false;
        }
        if self.ssh_dev() {
            self.toast(DEV_SET);
            return true;
        }
        if self.sys.ssh_password {
            if let Err(m) = ssh::password_off_allowed(self.ssh.keys.len()) {
                self.toast(m);
                return true;
            }
        }
        self.sys.ssh_password = !self.sys.ssh_password;
        self.sys_save();
        self.toast(if self.sys.ssh_password { "Password login on" } else { "Password login off: trusted keys only" });
        true
    }

    pub(super) fn ssh_activate(&mut self, it: Item) -> bool {
        match it {
            Item::SshImport | Item::SshRemove if self.ssh_dev() => self.toast(DEV_KEYS),
            Item::SshShowPass if self.ssh_dev() => self.toast(DEV_PASS),
            Item::SshShowPass => self.dialog = Some(self.ssh_password_lines()),
            Item::SshKeyList => self.dialog = Some(self.ssh_key_lines()),
            Item::SshImport => self.ssh_import(),
            Item::SshRemove => {
                if self.ssh.keys.is_empty() {
                    self.toast("No trusted keys");
                } else if let Err(m) = ssh::remove_allowed(self.ssh.keys.len(), self.sys.ssh_password) {
                    self.toast(m);
                } else {
                    self.open_picker(Item::SshRemoveKey);
                }
            }
            _ => return false,
        }
        true
    }

    fn ssh_login(&self) -> String {
        if self.net.addr.is_empty() {
            "ssh root@<address of the scope>".into()
        } else {
            format!("ssh root@{}", self.net.addr)
        }
    }

    /// The password, only when asked for (the web remote mirrors the screen while this dialog is open).
    fn ssh_password_lines(&self) -> Vec<String> {
        let mut d = vec!["SSH login".to_string(), self.ssh_login()];
        match self.ssh.dir.as_deref().and_then(ssh::password) {
            Some(p) => d.push(format!("Password  {}", p)),
            None => d.push("No password yet: SSH has not started".into()),
        }
        if !self.sys.ssh_password {
            d.push("Password login is off: trusted keys only".into());
        }
        if let Some(f) = &self.ssh.host_fp {
            d.push(format!("Host key  {}", f));
        }
        d
    }

    fn ssh_key_lines(&self) -> Vec<String> {
        let mut d = vec!["Trusted keys".to_string()];
        if self.ssh_dev() {
            d.push("Built into the image (developer SSH), read-only".into());
        } else if self.ssh.keys.is_empty() {
            d.push("None. Import *.pub files from a USB stick,".into());
            d.push("or use ssh-copy-id with the password".into());
        }
        d.extend(self.ssh.keys.iter().take(LIST_SHOWN).map(|k| format!("{}  {}", k.comment, k.fingerprint())));
        if self.ssh.keys.len() > LIST_SHOWN {
            d.push(format!("and {} more", self.ssh.keys.len() - LIST_SHOWN));
        }
        d
    }

    fn ssh_import(&mut self) {
        let Some(dir) = self.ssh.dir.clone().filter(|_| !self.ssh_dev()) else { return };
        if self.close_refuses("keys not changed") {
            return;
        }
        if !self.stick.mounted {
            return self.toast("No USB stick in the front port");
        }
        let text = match ssh::stick_text(&self.ssh.stick) {
            Ok(t) => t,
            Err(e) => return self.toast(&e),
        };
        let mut keys = match Keys::load(&dir) {
            Ok(k) => k,
            Err(e) => return self.toast(&format!("Keys not read: {}", e)),
        };
        let r = keys.import(&text);
        if r.added > 0 {
            if let Err(e) = keys.save(&dir) {
                return self.toast(&format!("Not saved: {}", e));
            }
        }
        self.ssh_read();
        self.toast(&r.summary());
    }

    /// A line of the remove picker.
    pub(super) fn ssh_remove_pick(&mut self, k: usize) {
        let Some(dir) = self.ssh.dir.clone().filter(|_| !self.ssh_dev()) else { return };
        if self.close_refuses("keys not changed") {
            return;
        }
        let mut keys = match Keys::load(&dir) {
            Ok(k) => k,
            Err(e) => return self.toast(&format!("Keys not read: {}", e)),
        };
        // the file may have changed since the picker opened (ssh-copy-id): check against what is there now
        let now = keys.keys();
        if now.get(k).map(|x| &x.blob) != self.ssh.keys.get(k).map(|x| &x.blob) {
            self.ssh_read();
            return self.toast("The keys changed, pick again");
        }
        if let Err(m) = ssh::remove_allowed(now.len(), self.sys.ssh_password) {
            return self.toast(m);
        }
        let Some(gone) = keys.remove(k) else { return };
        if let Err(e) = keys.save(&dir) {
            return self.toast(&format!("Not saved: {}", e));
        }
        self.ssh_read();
        self.toast(&format!("Removed {}", if gone.comment.is_empty() { gone.fingerprint() } else { gone.comment }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHpflgL+YU3dK6EtW+scyOzamlWiPXJSwQWA1mfwdC9N tester@host";

    fn with_dir(name: &str) -> (Ui, std::path::PathBuf) {
        let d = std::env::temp_dir().join(format!("oos-ui-ssh-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("usb")).unwrap();
        let mut u = crate::ui::testkit::demo_ui();
        u.set_ssh_dir(d.join("ssh"));
        u.ssh.stick = d.join("usb");
        u.sys.remote_ssh = true;
        u.open_menu(MenuId::Ssh);
        u.ssh_read();
        (u, d)
    }

    #[test]
    fn password_login_stays_on_without_a_key() {
        let (mut u, d) = with_dir("guard");
        assert_eq!(u.value(Item::SshKeys), "none");
        u.select_option(Item::SshPassword, "Off");
        assert!(u.sys.ssh_password, "no key: password login must stay on");
        assert!(u.toast.as_ref().unwrap().0.contains("locks root out"));
        // a key from the stick, then it may go off
        u.stick.mounted = true;
        std::fs::write(d.join("usb").join("id_ed25519.pub"), ED).unwrap();
        u.activate(Item::SshImport);
        assert_eq!(u.toast.as_ref().unwrap().0, "1 key added");
        assert_eq!(u.value(Item::SshKeys), "1");
        u.select_option(Item::SshPassword, "Off");
        assert!(!u.sys.ssh_password);
        // the last key cannot go while password login is off
        u.activate(Item::SshRemove);
        assert!(u.pick.is_none() && u.toast.as_ref().unwrap().0.contains("lock root out"));
        u.select_option(Item::SshPassword, "On");
        u.activate(Item::SshRemove);
        assert_eq!(u.pick.map(|p| p.it), Some(Item::SshRemoveKey));
        assert!(u.options(Item::SshRemoveKey)[0].starts_with("ed25519 tester@host SHA256:"));
        u.activate(Item::PickOpt(0));
        assert_eq!(u.toast.as_ref().unwrap().0, "Removed tester@host");
        assert_eq!(u.value(Item::SshKeys), "none");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn import_needs_a_stick_and_a_key_file() {
        let (mut u, d) = with_dir("import");
        u.activate(Item::SshImport);
        assert_eq!(u.toast.as_ref().unwrap().0, "No USB stick in the front port");
        u.stick.mounted = true;
        u.activate(Item::SshImport);
        assert!(u.toast.as_ref().unwrap().0.starts_with("No *.pub"));
        std::fs::write(d.join("usb").join("id_ed25519"), "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
        std::fs::write(d.join("usb").join("bad.pub"), "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
        u.activate(Item::SshImport);
        assert_eq!(u.toast.as_ref().unwrap().0, "0 keys added, 1 not taken (a private key, not a public one)");
        assert!(!d.join("ssh").join("authorized_keys").exists(), "nothing written when nothing was added");
        std::fs::remove_dir_all(&d).unwrap();
    }

    // Break it catches: a key import written to the card after the power tap.
    #[test]
    fn keys_are_not_changed_once_close_began() {
        let (mut u, d) = with_dir("closing");
        u.stick.mounted = true;
        std::fs::write(d.join("usb").join("id_ed25519.pub"), ED).unwrap();
        u.close_begin(crate::ui::PowerAction::Off);
        u.activate(Item::SshImport);
        assert_eq!(u.toast.as_ref().unwrap().0, "Shutting down: keys not changed");
        assert!(!d.join("ssh").join("authorized_keys").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_password_only_on_demand() {
        let (mut u, d) = with_dir("show");
        std::fs::create_dir_all(d.join("ssh")).unwrap();
        std::fs::write(d.join("ssh").join("password"), "abcd-efgh-jkmn-pqrs\n").unwrap();
        u.net.addr = "192.0.2.10".into();
        let d_items = u.dlg_layout().unwrap();
        for r in &d_items.rows {
            assert!(!u.value(r.it).contains("abcd"), "{:?} shows the password", r.it);
        }
        u.activate(Item::SshShowPass);
        let lines = u.dialog.clone().unwrap();
        assert_eq!(lines[1], "ssh root@192.0.2.10");
        assert_eq!(lines[2], "Password  abcd-efgh-jkmn-pqrs");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// An image with developer access: the image's keys in `image`, the card's settings with SSH off.
    fn with_dev(name: &str) -> (Ui, std::path::PathBuf) {
        let (mut u, d) = with_dir(name);
        std::fs::create_dir_all(d.join("image")).unwrap();
        std::fs::write(d.join("image").join("authorized_keys"), format!("{}\n", ED)).unwrap();
        u.set_ssh_dev(d.join("image"));
        u.sys.remote_ssh = false;
        u.sys.ssh_password = true;
        u.ssh_read();
        (u, d)
    }

    // Break it catches: the panel saying SSH is off (the saved switch) while developer SSH listens, a switch that
    // stops it, or keys imported into the folder in RAM while Dropbear reads the image's
    #[test]
    fn developer_ssh_is_shown_and_left_alone() {
        let (mut u, d) = with_dev("dev");
        assert_eq!(u.value(Item::RemSsh), DEV_ROW);
        assert_ne!(u.value(Item::SshState), "off", "the listener's state, not the saved switch");
        u.open_menu(MenuId::Remote);
        u.adjust(Item::RemSsh, 1);
        assert!(!u.sys.remote_ssh, "the switch changes nothing");
        assert_eq!(u.toast.as_ref().unwrap().0, DEV_SET);
        assert_eq!(u.value(Item::RemSsh), DEV_ROW);
        u.open_menu(MenuId::Ssh);
        assert_eq!(u.value(Item::SshPassword), "off: image keys only");
        u.select_option(Item::SshPassword, "Off");
        assert!(u.sys.ssh_password, "the card's setting stays as it is");
        assert_eq!(u.value(Item::SshKeys), "1");
        u.activate(Item::SshKeyList);
        let lines = u.dialog.take().unwrap();
        assert!(lines.iter().any(|l| l.contains("read-only")) && lines.iter().any(|l| l.contains("tester@host")));
        u.activate(Item::SshShowPass);
        assert!(u.dialog.is_none(), "no password to show: password login is off");
        assert_eq!(u.toast.as_ref().unwrap().0, DEV_PASS);
        u.stick.mounted = true;
        std::fs::write(d.join("usb").join("other.pub"), ED.replace("tester@host", "other@host")).unwrap();
        u.activate(Item::SshImport);
        assert_eq!(u.toast.as_ref().unwrap().0, DEV_KEYS);
        u.activate(Item::SshRemove);
        assert_eq!(u.toast.as_ref().unwrap().0, DEV_KEYS);
        assert!(u.pick.is_none());
        assert!(!d.join("ssh").join("authorized_keys").exists(), "nothing written to the folder in RAM");
        assert_eq!(std::fs::read_to_string(d.join("image").join("authorized_keys")).unwrap(), format!("{}\n", ED));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Whether the screen shows, in the control of row `it` of the open menu, the line `text` and nothing else: the
    /// menu rendered, against the same picture with that control cleared to the dialog's background and the line drawn
    /// there as a text row draws it, in a font that fits the row.
    fn drawn_as_text(u: &mut Ui, it: Item, text: &str) -> bool {
        u.toast = None;
        let mut cv = Canvas::new(W, H);
        u.render(&mut cv);
        let c = u.dlg_layout().unwrap().rows.iter().find(|r| r.it == it).unwrap().ctrl;
        let f = u.text_row_font(c.w, text);
        assert!(f.width(text) <= c.w, "{:?}: '{}' wider than its row", it, text);
        let mut want = Canvas::new(W, H);
        want.px = cv.px.clone();
        want.fill(c, DLG_BG);
        want.text_in(f, c, 1, text, TEXT);
        let at = |y: i32, x: i32| (y * W + x) as usize;
        (c.y..c.y + c.h).all(|y| (c.x..c.x + c.w).all(|x| cv.px[at(y, x)] == want.px[at(y, x)]))
    }

    fn ctl_of(u: &Ui, it: Item) -> Ctl {
        u.dlg_layout().unwrap().rows.iter().find(|r| r.it == it).unwrap().ctl.clone()
    }

    // Break it catches: the SSH row drawn as the switch of the saved `remote.ssh` (Off) while developer SSH listens,
    // its marker only in a value nobody sees (found on a unit); Password login drawn as a switch; the Firewall row and
    // the Network page's Other access line saying nothing of SSH's own list and keys
    #[test]
    fn developer_ssh_rows_are_drawn_as_their_text() {
        let (mut u, d) = with_dir("drawn-switch");
        u.open_menu(MenuId::Remote);
        assert!(matches!(ctl_of(&u, Item::RemSsh), Ctl::Switch(true)), "without developer access: the switch");
        u.sys.remote_ssh = false;
        assert!(matches!(ctl_of(&u, Item::RemSsh), Ctl::Switch(false)));
        assert!(!drawn_as_text(&mut u, Item::RemSsh, "Off"), "the check tells a switch from a line of text");
        assert!(drawn_as_text(&mut u, Item::RemFirewall, "on: this network"));
        std::fs::remove_dir_all(&d).unwrap();

        let (mut u, d) = with_dev("drawn");
        u.open_menu(MenuId::Remote);
        assert!(matches!(ctl_of(&u, Item::RemSsh), Ctl::Text));
        assert!(drawn_as_text(&mut u, Item::RemSsh, DEV_ROW));
        assert!(drawn_as_text(&mut u, Item::RemFirewall, "on: this network; SSH: developer list"));
        u.sys.set_net_allow(Some("192.0.2.0/24"));
        assert!(drawn_as_text(&mut u, Item::RemFirewall, "on; SSH: developer list"));
        // a tap on the row changes nothing
        let c = u.dlg_layout().unwrap().rows.iter().find(|r| r.it == Item::RemSsh).unwrap().ctrl;
        u.tap(c.x + c.w / 2, c.y + c.h / 2);
        assert!(!u.sys.remote_ssh);
        u.open_menu(MenuId::Ssh);
        assert!(matches!(ctl_of(&u, Item::SshPassword), Ctl::Text));
        assert!(drawn_as_text(&mut u, Item::SshPassword, DEV_PASSWORD_ROW));
        u.open_menu(MenuId::Network);
        assert!(drawn_as_text(&mut u, Item::NetPorts, "SCPI 5555, VXI-11, SSH 22 (image keys only)"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_page_has_two_columns_of_four() {
        let (u, d) = with_dir("layout");
        let dl = u.dlg_layout().unwrap();
        let y = |it: Item| dl.rows.iter().find(|r| r.it == it).unwrap().ctrl.y;
        assert_eq!(y(Item::SshState), y(Item::SshKeys));
        assert_eq!(y(Item::SshHostKey), y(Item::SshRemove));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
