//! Wi-Fi, on the Paritas OS: which networks there are, and joining one.
//!
//! `wpa_supplicant` joins it, one for each adapter, in a unit of the OS
//! (`paritas-wifi@wlan0`) that udev starts as the adapter appears, apart from
//! this server: Wi-Fi is there also when that has trouble. The unit has `paritas
//! wifi write-config` make its configuration from the setting first. The address
//! comes from systemd-networkd, whose file for Wi-Fi gives its routes a higher
//! metric than a cable's, so a cable is used where there is one.
//!
//! The password is kept on the stick as it is: WPA3 needs it so. It is in no
//! answer, no log and no command.

use crate::docker::Programs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Where the setting is kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/wifi.json";
/// What `wpa_supplicant` reads: in memory.
pub const SUPPLICANT_CONFIG: &str = "/run/paritas/wifi.conf";
/// The countries, by their two letters (tzdata).
const COUNTRIES: &str = "/usr/share/zoneinfo/iso3166.tab";

/// Said where it is not managed.
pub const NOT_MANAGED: &str =
    "Wi-Fi is set up by Paritas on the Paritas OS only: on another system, use that system's tools";

/// How long joining may take, in looks of half a second.
const LOOKS: usize = 60;

/// The network to join.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiSettings {
    /// The country, by its two letters: which channels may be used, and how loud.
    pub country: String,
    /// Its name.
    pub ssid: String,
    /// Its password; `None` for an open one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Whether it does not tell its name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

impl std::fmt::Debug for WifiSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WifiSettings")
            .field("country", &self.country)
            .field("ssid", &self.ssid)
            .field("password", &self.password.as_ref().map(|_| "…"))
            .field("hidden", &self.hidden)
            .finish()
    }
}

impl WifiSettings {
    /// Why it cannot be used, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        let letters = |c: &str| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase());
        if !letters(&self.country) {
            return Err("choose the country: its rules say which channels may be used".into());
        }
        if self.ssid.is_empty() || self.ssid.len() > 32 {
            return Err("a network's name has 1 to 32 letters".into());
        }
        if self.ssid.chars().any(char::is_control) {
            return Err("the network's name has a character that cannot be typed".into());
        }
        let Some(password) = &self.password else {
            return Ok(());
        };
        let plain = password.bytes().all(|b| (32..127).contains(&b));
        if !(8..=63).contains(&password.len()) || !plain {
            return Err(
                "a Wi-Fi password has 8 to 63 letters, digits and signs, without accents".into(),
            );
        }
        Ok(())
    }

    /// The configuration of `wpa_supplicant` for it.
    pub fn supplicant(&self) -> Result<String, String> {
        self.check()?;
        // By its bytes, as it may have any character.
        let ssid: String = self.ssid.bytes().map(|b| format!("{b:02x}")).collect();
        let mut out = format!(
            "# Made by Paritas from its setting (Settings › Network): changes here are lost.\n\
             country={}\nsae_pwe=2\nnetwork={{\n\tssid={ssid}\n",
            self.country
        );
        if self.hidden {
            out += "\tscan_ssid=1\n";
        }
        match &self.password {
            // Up to the last quote of the line, so that one in it does no harm.
            Some(p) => {
                out += &format!(
                    "\tkey_mgmt=WPA-PSK WPA-PSK-SHA256 SAE\n\tieee80211w=1\n\tpsk=\"{p}\"\n\t\
                     sae_password=\"{p}\"\n"
                );
            }
            None => out += "\tkey_mgmt=NONE\n",
        }
        Ok(out + "}\n")
    }
}

/// How a network lets devices in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Security {
    /// Everybody: nothing is encrypted.
    #[default]
    Open,
    /// With a password (WPA2 or WPA3).
    Password,
    /// In a way that is not supported: WEP, or with a login of one's own.
    Other,
}

/// A network that was heard.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeardNetwork {
    /// Its name.
    pub ssid: String,
    /// How loud it is, in percent.
    pub signal: u8,
    /// How it lets devices in.
    pub security: Security,
}

/// A Wi-Fi adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Adapter {
    /// What the kernel calls it: `wlan0`.
    pub name: String,
    /// The network it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssid: Option<String>,
    /// How loud that is, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<u8>,
    /// How fast it sends, as the adapter says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
    /// Its addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
}

/// Wi-Fi as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiInfo {
    /// Why it cannot be set up here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The adapters.
    pub adapters: Vec<Adapter>,
    /// The network it is to join, without its password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<WifiSettings>,
    /// Whether that has one.
    #[serde(default)]
    pub secured: bool,
    /// The countries to choose from: two letters, and a name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<(String, String)>,
}

/// What is asked about Wi-Fi.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WifiAct {
    /// Listen for networks: answered with [`HeardNetwork`]s.
    Scan,
    /// Join one. Where that does not work, it goes back to the one before.
    Join(WifiSettings),
    /// Leave it, and forget its password.
    Forget,
}

/// Decibels below a milliwatt as people read them: -50 and louder is all.
fn percent(dbm: f64) -> u8 {
    ((dbm + 100.0) * 2.0).clamp(0.0, 100.0) as u8
}

/// A name as `iw` writes it, with `\x20` for what is not a plain character.
fn name_in(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let code = bytes
            .get(at..at + 4)
            .filter(|c| c.starts_with(b"\\x"))
            .and_then(|c| std::str::from_utf8(&c[2..]).ok())
            .and_then(|c| u8::from_str_radix(c, 16).ok());
        match code {
            Some(b) => {
                out.push(b);
                at += 4;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The adapters in what `iw dev` says: those that join networks.
pub(crate) fn adapters_in(text: &str) -> Vec<String> {
    let mut found: Vec<(String, bool)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("Interface ") {
            found.push((name.to_owned(), true));
        } else if line.starts_with("Unnamed") {
            // For use between two devices: what follows is about that.
            found.push((String::new(), false));
        } else if let (Some(kind), Some(last)) = (line.strip_prefix("type "), found.last_mut()) {
            last.1 = kind == "managed" && !last.0.is_empty();
        }
    }
    let mut names: Vec<String> = found.into_iter().filter(|f| f.1).map(|f| f.0).collect();
    names.sort();
    names
}

/// What an adapter is in, in what `iw dev wlan0 link` says.
fn link_in(text: &str) -> Option<(String, Option<u8>, Option<String>)> {
    if !text.trim_start().starts_with("Connected to") {
        return None;
    }
    let value = |key: &str| {
        let line = text.lines().find_map(|l| l.trim().strip_prefix(key))?;
        Some(line.trim().to_owned())
    };
    let signal = value("signal:").and_then(|s| s.split(' ').next()?.parse().ok());
    // `1200.9 MBit/s 80MHz …`
    let speed = value("tx bitrate:").and_then(|s| {
        let mut words = s.split(' ');
        let fast: f64 = words.next()?.parse().ok()?;
        Some(format!("{fast:.0} Mbit/s"))
    });
    Some((name_in(&value("SSID:")?), signal.map(percent), speed))
}

/// The networks in what `iw dev wlan0 scan` says, the loudest first; each name
/// once, as a network may have several stations.
fn heard_in(text: &str) -> Vec<HeardNetwork> {
    let mut found: Vec<HeardNetwork> = Vec::new();
    let mut keep = |one: Option<HeardNetwork>| {
        let Some(one) = one.filter(|o| !o.ssid.trim_matches('\0').is_empty()) else {
            return;
        };
        match found.iter_mut().find(|f| f.ssid == one.ssid) {
            Some(known) if known.signal >= one.signal => {}
            Some(known) => *known = one,
            None => found.push(one),
        }
    };
    let mut now: Option<HeardNetwork> = None;
    for line in text.lines() {
        if line.starts_with("BSS ") {
            keep(now.take());
            now = Some(HeardNetwork::default());
            continue;
        }
        let Some(one) = &mut now else { continue };
        let line = line.trim();
        if let Some(name) = line.strip_prefix("SSID:") {
            // Its own spaces at the ends are written `\x20`.
            one.ssid = name_in(name.trim());
        } else if let Some(dbm) = line.strip_prefix("signal:") {
            let dbm = dbm.trim().split(' ').next().and_then(|d| d.parse().ok());
            one.signal = dbm.map_or(0, percent);
        } else if line.starts_with("capability:") && line.contains("Privacy") {
            // WEP, unless it says more.
            one.security = Security::Other;
        } else if let Some(suites) = line.strip_prefix("* Authentication suites:") {
            let has = |s: &str| suites.split_whitespace().any(|w| w == s);
            if has("PSK") || has("SAE") || has("PSK/SHA-256") {
                one.security = Security::Password;
            } else if one.security != Security::Password {
                one.security = Security::Other;
            }
        }
    }
    keep(now);
    found.sort_by(|a, b| (b.signal, &a.ssid).cmp(&(a.signal, &b.ssid)));
    found
}

/// Whether that is what `wpa_supplicant` says of a wrong password: with WPA2, in
/// words; with WPA3, the second half of the handshake fails, which proves that
/// both know it.
fn wrong_key(said: &str) -> bool {
    said.contains("reason=WRONG_KEY")
        || said.contains("pre-shared key may be incorrect")
        || said.contains("auth_type=3 auth_transaction=2 ")
}

/// The countries in tzdata's list.
fn countries_in(text: &str) -> Vec<(String, String)> {
    let lines = text.lines().filter(|l| !l.starts_with('#'));
    let pairs = lines.filter_map(|l| l.split_once('\t'));
    let mut all: Vec<(String, String)> = pairs.map(|(c, n)| (c.into(), n.into())).collect();
    all.sort_by(|a, b| a.1.cmp(&b.1));
    all
}

/// Wi-Fi, for the server.
pub struct Wifi {
    /// Where the setting is; `None` where it is not managed.
    config: Option<PathBuf>,
    programs: Box<dyn Programs>,
    /// One change at a time.
    turn: Mutex<()>,
}

impl Default for Wifi {
    /// Not managed: every change is refused.
    fn default() -> Wifi {
        Wifi::new(None)
    }
}

impl std::fmt::Debug for Wifi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wifi")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Answers a request about Wi-Fi, or gives it back.
pub fn answer(
    wifi: &Wifi,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    Ok(match req {
        Request::Wifi => Response::Wifi(Box::new(wifi.info())),
        Request::ActOnWifi {
            act: WifiAct::Scan, ..
        } => match wifi.scan() {
            Ok(found) => Response::WifiNetworks(found),
            Err(e) => Response::Error(e),
        },
        Request::ActOnWifi { act } => match wifi.act(act) {
            Ok(said) => Response::Done(said),
            Err(e) => Response::Error(e),
        },
        other => return Err(Box::new(other)),
    })
}

fn unit(adapter: &str) -> String {
    format!("paritas-wifi@{adapter}.service")
}

impl Wifi {
    /// Wi-Fi with its setting in `config` (`None`: not managed here).
    pub fn new(config: Option<PathBuf>) -> Wifi {
        Wifi::with_programs(config, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(config: Option<PathBuf>, programs: Box<dyn Programs>) -> Wifi {
        Wifi {
            config,
            programs,
            turn: Mutex::new(()),
        }
    }

    fn settings(&self) -> Option<WifiSettings> {
        crate::record::load(self.config.as_deref()?)
    }

    fn keep(&self, settings: Option<&WifiSettings>) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        let done = match settings {
            Some(s) => {
                crate::record::save(file, &serde_json::to_vec_pretty(s).expect("serialises"))
            }
            None => crate::record::remove(file).map(drop),
        };
        done.map_err(|e| format!("{}: {e}", file.display()))
    }

    fn adapters(&self) -> Vec<String> {
        adapters_in(&self.programs.run("iw", &["dev"]).unwrap_or_default())
    }

    fn joined(&self, adapter: &str) -> Option<(String, Option<u8>, Option<String>)> {
        link_in(&self.programs.run("iw", &["dev", adapter, "link"]).ok()?)
    }

    fn addresses(&self, adapter: &str) -> Vec<String> {
        let args = ["-d", "-j", "address", "show", "dev", adapter];
        let found = self.programs.run("ip", &args).unwrap_or_default();
        let found = crate::system::interfaces_in(&found).into_iter();
        found.flat_map(|i| i.addresses).collect()
    }

    /// Wi-Fi as it is.
    pub fn info(&self) -> WifiInfo {
        if self.config.is_none() {
            return WifiInfo {
                unavailable: Some(NOT_MANAGED.into()),
                ..WifiInfo::default()
            };
        }
        let adapters = self.adapters().into_iter().map(|name| {
            let (ssid, signal, speed) = match self.joined(&name) {
                Some((ssid, signal, speed)) => (Some(ssid), signal, speed),
                None => (None, None, None),
            };
            Adapter {
                addresses: self.addresses(&name),
                name,
                ssid,
                signal,
                speed,
            }
        });
        let settings = self.settings();
        let list = self.programs.host(Path::new(COUNTRIES));
        WifiInfo {
            unavailable: None,
            adapters: adapters.collect(),
            secured: settings.as_ref().is_some_and(|s| s.password.is_some()),
            network: settings.map(|s| WifiSettings {
                password: None,
                ..s
            }),
            countries: countries_in(&std::fs::read_to_string(list).unwrap_or_default()),
        }
    }

    /// The networks that are heard now.
    pub fn scan(&self) -> Result<Vec<HeardNetwork>, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let adapters = self.adapters();
        let adapter = adapters.first().ok_or("there is no Wi-Fi adapter")?;
        self.unblock();
        self.programs
            .run("ip", &["link", "set", "dev", adapter, "up"])?;
        let mut last = String::new();
        // It may be listening already, for who joins a network.
        for _ in 0..10 {
            match self.programs.run("iw", &["dev", adapter, "scan"]) {
                Ok(text) => return Ok(heard_in(&text)),
                Err(e) => last = e,
            }
            if !last.contains("busy") && !last.contains("-16") {
                break;
            }
            std::thread::sleep(self.programs.patience(Duration::from_millis(700)));
        }
        Err(format!("the adapter cannot listen: {last}"))
    }

    /// Turns on what a key, or the system before this one, turned off.
    fn unblock(&self) {
        let all = self.programs.host(Path::new("/sys/class/rfkill"));
        for entry in std::fs::read_dir(all).into_iter().flatten().flatten() {
            let kind = std::fs::read_to_string(entry.path().join("type"));
            if kind.is_ok_and(|k| k.trim() == "wlan") {
                let _ = std::fs::write(entry.path().join("soft"), "0");
            }
        }
    }

    /// Writes the configuration of `wpa_supplicant`, before that starts.
    pub fn write_config(&self) -> Result<(), String> {
        let settings = self.settings().ok_or("no Wi-Fi network is set")?;
        self.unblock();
        let text = settings.supplicant()?;
        let file = self.programs.host(Path::new(SUPPLICANT_CONFIG));
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        // Readable by root only, as a record is.
        crate::record::save(&file, text.as_bytes()).map_err(|e| format!("{SUPPLICANT_CONFIG}: {e}"))
    }

    fn act(&self, act: WifiAct) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let _turn = self.turn.lock().unwrap();
        match act {
            WifiAct::Scan => Err("that is asked for by itself".into()),
            WifiAct::Join(settings) => self.join(settings),
            WifiAct::Forget => {
                if self.settings().is_none() {
                    return Err("no Wi-Fi network is set".into());
                }
                self.keep(None)?;
                self.stop();
                Ok("the server left the Wi-Fi network, and forgot its password".into())
            }
        }
    }

    fn stop(&self) {
        for adapter in self.adapters() {
            let _ = self.programs.run("systemctl", &["stop", &unit(&adapter)]);
        }
        let file = self.programs.host(Path::new(SUPPLICANT_CONFIG));
        let _ = crate::record::remove(&file);
    }

    fn start(&self, adapters: &[String]) -> Result<(), String> {
        for adapter in adapters {
            self.programs
                .run("systemctl", &["restart", &unit(adapter)])?;
        }
        Ok(())
    }

    fn join(&self, mut new: WifiSettings) -> Result<String, String> {
        new.password = new.password.filter(|p| !p.is_empty());
        let old = self.settings();
        // The password is kept where only the rest is changed.
        if let Some(old) = old.as_ref().filter(|o| o.ssid == new.ssid)
            && new.password.is_none()
        {
            new.password.clone_from(&old.password);
        }
        new.check()?;
        let adapters = self.adapters();
        if adapters.is_empty() {
            return Err("there is no Wi-Fi adapter".into());
        }
        self.keep(Some(&new))?;
        let why = match self.start(&adapters).and_then(|()| self.wait_for(&new)) {
            Ok(address) => return Ok(format!("joined {}: the address is {address}", new.ssid)),
            Err(why) => why,
        };
        // Back to where it was: it may be how the server is reached.
        self.keep(old.as_ref())?;
        let after = match &old {
            Some(o) => {
                let _ = self.start(&adapters);
                format!(", and the server goes back to {}", o.ssid)
            }
            None => {
                self.stop();
                String::new()
            }
        };
        Err(format!("{} was not joined: {why}{after}", new.ssid))
    }

    /// Joins the first network of a server, from its own (see [`crate::hotspot`]):
    /// its address there, or why it was not joined. Nothing is kept then.
    pub fn join_first(&self, new: &WifiSettings) -> Result<String, String> {
        let _turn = self.turn.lock().unwrap();
        self.keep(Some(new))?;
        let joined = self
            .start(&self.adapters())
            .and_then(|()| self.wait_for(new));
        if joined.is_err() {
            self.keep(None)?;
            self.stop();
        }
        joined
    }

    /// Waits until one adapter is in the network, and has an address: which.
    fn wait_for(&self, new: &WifiSettings) -> Result<String, String> {
        let mut inside = None;
        for look in 0..LOOKS {
            std::thread::sleep(self.programs.patience(Duration::from_millis(500)));
            for adapter in self.adapters() {
                if self.joined(&adapter).is_none_or(|j| j.0 != new.ssid) {
                    continue;
                }
                let has = self.addresses(&adapter);
                // Not one that it gave itself.
                let given = has.iter().find(|a| !a.starts_with("169.254."));
                if let Some(address) = given {
                    return Ok(address.split('/').next().unwrap_or(address).to_owned());
                }
                inside = Some(adapter);
            }
            // Said soon, and then again and again.
            if look % 4 == 3 && self.refused() {
                return Err("the password is not right".into());
            }
        }
        Err(match inside {
            Some(_) => "it gives no address: its router has to have DHCP turned on".into(),
            None if new.hidden => "it was not heard, or does not let the server in".into(),
            None => {
                "it was not heard, or does not let the server in: check its name, and whether it is \
                     near enough"
                    .into()
            }
        })
    }

    /// Whether `wpa_supplicant` says, since it was started, that the password is
    /// wrong.
    fn refused(&self) -> bool {
        self.adapters().iter().any(|adapter| {
            let unit = unit(adapter);
            let show = ["show", "-P", "InvocationID", &unit];
            let Ok(run) = self.programs.run("systemctl", &show) else {
                return false;
            };
            let this = format!("_SYSTEMD_INVOCATION_ID={}", run.trim());
            let args = ["--no-pager", "-o", "cat", &this];
            let said = self.programs.run("journalctl", &args).unwrap_or_default();
            wrong_key(&said)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn settings(ssid: &str, password: Option<&str>) -> WifiSettings {
        WifiSettings {
            country: "DE".into(),
            ssid: ssid.into(),
            password: password.map(str::to_owned),
            hidden: false,
        }
    }

    #[test]
    fn what_is_refused() {
        assert_eq!(settings("Home", Some("long enough")).check(), Ok(()));
        assert_eq!(settings("Zu Hause \"5\" ☕", None).check(), Ok(()));
        for (s, why) in [
            (settings("", None), "1 to 32"),
            (settings(&"x".repeat(33), None), "1 to 32"),
            (settings("a\nb", None), "cannot be typed"),
            (settings("Home", Some("short")), "8 to 63"),
            (settings("Home", Some("with\nnewline")), "8 to 63"),
            (settings("Home", Some("paßwort123")), "accents"),
        ] {
            assert!(s.check().unwrap_err().contains(why), "{s:?}");
        }
        let nowhere = WifiSettings {
            country: "de".into(),
            ..settings("Home", None)
        };
        assert!(nowhere.check().is_err());
        assert!(!format!("{:?}", settings("Home", Some("secret word"))).contains("secret"));
    }

    #[test]
    fn the_supplicants_configuration() {
        let text = settings("Hé \"}", Some("a\"b} #c d")).supplicant().unwrap();
        assert!(text.contains("country=DE\n"));
        assert!(text.contains("\tssid=48c3a920227d\n"));
        assert!(text.contains("\tpsk=\"a\"b} #c d\"\n") && text.contains("SAE"));
        assert!(!text.contains("scan_ssid"));
        let open = WifiSettings {
            hidden: true,
            ..settings("Cafe", None)
        };
        let text = open.supplicant().unwrap();
        assert!(text.contains("key_mgmt=NONE\n") && text.contains("scan_ssid=1\n"));
        assert!(!text.contains("psk"));
    }

    const SCAN: &str = "BSS 02:00:00:00:01:00(on wlan0)\n\
        \tcapability: ESS Privacy ShortSlotTime (0x0411)\n\tsignal: -62.00 dBm\n\tSSID: Home\n\
        \tRSN:\t * Version: 1\n\t\t * Group cipher: CCMP\n\t\t * Authentication suites: PSK SAE\n\
        BSS 02:00:00:00:02:00(on wlan0) -- associated\n\
        \tcapability: ESS Privacy (0x0411)\n\tsignal: -40.00 dBm\n\tSSID: Home\n\
        \tRSN:\t * Version: 1\n\t\t * Authentication suites: PSK\n\
        BSS 02:00:00:00:03:00(on wlan0)\n\
        \tcapability: ESS (0x0401)\n\tsignal: -80.00 dBm\n\tSSID: Caf\\xc3\\xa9\\x20\n\
        BSS 02:00:00:00:04:00(on wlan0)\n\
        \tcapability: ESS Privacy (0x0411)\n\tsignal: -70.00 dBm\n\tSSID: Old\n\
        BSS 02:00:00:00:05:00(on wlan0)\n\
        \tcapability: ESS Privacy (0x0411)\n\tsignal: -71.00 dBm\n\tSSID: Office\n\
        \tRSN:\t * Version: 1\n\t\t * Authentication suites: IEEE 802.1X\n\
        BSS 02:00:00:00:06:00(on wlan0)\n\tsignal: -30.00 dBm\n\tSSID: \n\
        BSS 02:00:00:00:07:00(on wlan0)\n\tsignal: -30.00 dBm\n\tSSID: \\x00\\x00\\x00\n";

    #[test]
    fn what_iw_says() {
        let found = heard_in(SCAN);
        let found: Vec<(&str, u8, Security)> = found
            .iter()
            .map(|f| (f.ssid.as_str(), f.signal, f.security))
            .collect();
        assert_eq!(
            found,
            [
                ("Home", 100, Security::Password),
                ("Old", 60, Security::Other),
                ("Office", 58, Security::Other),
                ("Café ", 40, Security::Open),
            ]
        );
        let dev = "phy#1\n\tInterface wlan1\n\t\tifindex 5\n\t\ttype managed\nphy#0\n\tUnnamed/non-netdev interface\n\
                   \t\ttype P2P-device\n\tInterface ap0\n\t\ttype AP\n\tInterface wlan0\n\t\ttype managed\n";
        assert_eq!(adapters_in(dev), ["wlan0", "wlan1"]);
        let link = "Connected to 02:00:00:00:01:00 (on wlan0)\n\tSSID: Caf\\xc3\\xa9\n\tfreq: 5180.0\n\
                    \tsignal: -61 dBm\n\trx bitrate: 6.0 MBit/s\n\ttx bitrate: 866.7 MBit/s VHT-MCS 9\n";
        assert_eq!(
            link_in(link),
            Some(("Café".into(), Some(78), Some("867 Mbit/s".into())))
        );
        assert_eq!(link_in("Not connected.\n"), None);
    }

    #[test]
    fn a_wrong_password_in_either_kind() {
        let wpa2 = "wlan0: CTRL-EVENT-SSID-TEMP-DISABLED id=0 ssid=\"Home\" auth_failures=1 duration=10 reason=WRONG_KEY";
        let wpa3 = "wlan0: CTRL-EVENT-AUTH-REJECT 02:00:00:00:01:00 auth_type=3 auth_transaction=2 status_code=1";
        assert!(wrong_key(wpa2) && wrong_key(wpa3));
        // One that is full, or far away.
        assert!(!wrong_key("wlan0: CTRL-EVENT-ASSOC-REJECT status_code=17"));
        assert!(!wrong_key(
            "wlan0: CTRL-EVENT-AUTH-REJECT 02:00:00:00:01:00 auth_type=3 auth_transaction=1 status_code=1"
        ));
    }

    #[test]
    fn countries_by_name() {
        let text = "# a comment\nDE\tGermany\nAT\tAustria\n";
        let found = countries_in(text);
        assert_eq!(found[0], ("AT".into(), "Austria".into()));
        assert_eq!(found.len(), 2);
    }

    /// A system with one adapter, and a router that lets in who has `right`.
    struct House {
        root: PathBuf,
        right: &'static str,
        ran: Arc<Mutex<Vec<String>>>,
    }

    impl House {
        /// What the supplicant was last started with.
        fn asked(&self) -> String {
            std::fs::read_to_string(self.root.join("run/paritas/wifi.conf")).unwrap_or_default()
        }
    }

    impl Programs for House {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            let all = format!("{program} {}", args.join(" "));
            self.ran.lock().unwrap().push(all.clone());
            let inside = self.asked().contains(&format!("psk=\"{}\"", self.right));
            Ok(match all.as_str() {
                "iw dev" => "phy#0\n\tInterface wlan0\n\t\ttype managed\n".into(),
                "iw dev wlan0 scan" => SCAN.into(),
                "iw dev wlan0 link" if inside => {
                    "Connected to 02:00:00:00:01:00 (on wlan0)\n\tSSID: Home\n\tsignal: -50 dBm\n"
                        .into()
                }
                "iw dev wlan0 link" => "Not connected.\n".into(),
                a if a.starts_with("ip -d -j") => {
                    r#"[{"ifname":"wlan0","link_type":"ether","address":"02:00:00:00:00:01","operstate":"UP","addr_info":[{"scope":"global","local":"192.0.2.7","prefixlen":24}]}]"#.into()
                }
                a if a == format!("systemctl restart {}", unit("wlan0")) => {
                    // As the unit does.
                    let house = House { root: self.root.clone(), right: self.right, ran: Arc::default() };
                    Wifi::with_programs(Some(self.root.join("wifi.json")), Box::new(house)).write_config()?;
                    String::new()
                }
                a if a.starts_with("journalctl") => {
                    "wlan0: CTRL-EVENT-SSID-TEMP-DISABLED id=0 ssid=\"Home\" reason=WRONG_KEY".into()
                }
                _ => String::new(),
            })
        }
        fn write(&self, _: &Path, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn host(&self, path: &Path) -> PathBuf {
            self.root.join(path.strip_prefix("/").unwrap_or(path))
        }
        fn mounted(&self, _: &Path) -> bool {
            false
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
        fn patience(&self, _: Duration) -> Duration {
            Duration::from_millis(1)
        }
    }

    #[test]
    fn joining_and_back_to_the_one_before() {
        let root = std::env::temp_dir().join(format!("paritas-wifi-{}", std::process::id()));
        std::fs::create_dir_all(root.join("run/paritas")).unwrap();
        let ran: Arc<Mutex<Vec<String>>> = Arc::default();
        let house = House {
            root: root.clone(),
            right: "long enough",
            ran: Arc::clone(&ran),
        };
        let file = root.join("wifi.json");
        let wifi = Wifi::with_programs(Some(file.clone()), Box::new(house));
        let join = |s| wifi.act(WifiAct::Join(s));
        // A wrong password the first time: nothing is kept.
        let why = join(settings("Home", Some("not the one"))).unwrap_err();
        assert!(why.contains("the password is not right"), "{why}");
        assert!(!file.exists() && wifi.info().network.is_none());

        let said = join(settings("Home", Some("long enough"))).unwrap();
        assert!(
            said.contains("joined Home: the address is 192.0.2.7"),
            "{said}"
        );
        let info = wifi.info();
        assert_eq!(info.adapters[0].ssid.as_deref(), Some("Home"));
        assert!(info.secured && info.network.unwrap().password.is_none());
        // Another that does not work: back to this one, whose password is kept.
        let why = join(settings("Home2", Some("also wrong"))).unwrap_err();
        assert!(why.ends_with("the server goes back to Home"), "{why}");
        assert_eq!(wifi.settings(), Some(settings("Home", Some("long enough"))));
        assert!(wifi.joined("wlan0").is_some());
        // Only the country: the password need not be typed again.
        let moved = WifiSettings {
            country: "AT".into(),
            ..settings("Home", None)
        };
        assert!(join(moved).is_ok());
        assert_eq!(
            wifi.settings().unwrap().password.as_deref(),
            Some("long enough")
        );
        assert_eq!(wifi.scan().unwrap().len(), 4);
        wifi.act(WifiAct::Forget).unwrap();
        assert!(!file.exists() && !root.join("run/paritas/wifi.conf").exists());
        assert!(wifi.act(WifiAct::Forget).is_err());
        // The password was in no command.
        let all = ran.lock().unwrap().join("\n");
        assert!(
            !all.contains("long enough") && !all.contains("wrong"),
            "{all}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn not_on_another_system() {
        let wifi = Wifi::default();
        assert!(wifi.info().unavailable.is_some());
        assert!(wifi.scan().is_err());
        assert!(wifi.act(WifiAct::Forget).is_err());
    }
}
