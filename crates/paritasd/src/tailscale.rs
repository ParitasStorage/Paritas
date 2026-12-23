//! Reaching the server from anywhere over Tailscale, a private network
//! between one's own devices (WireGuard), on the Paritas OS.
//!
//! Its programs are an optional package of the release
//! ([`crate::packages`]), so turning it on downloads nothing. The daemon
//! runs in a unit of the OS (`paritas-tailscale`), apart from the array and
//! from this server: it is there also when those have trouble.
//!
//! What it knows (the key that is its identity) it keeps in one file, which
//! it replaces by renaming a new one over it. The stick's FAT cannot do that
//! safely (see [`crate::record`]), and a server that lost it would be gone
//! from the network one manages it through. So the daemon's file is in
//! memory, and this server keeps a copy on the stick, and puts it back at
//! the start.
//!
//! The daemon sends no logs to Tailscale, and does not lock its key to the
//! board's TPM, so that the stick works in another board.

use crate::docker::Programs;
use crate::packages::Packages;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Where the settings are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/tailscale.json";
/// The copy of what the daemon knows, beside the settings.
const KEPT: &str = "tailscale-state.json";
/// The daemon's own file.
const STATE: &str = "/var/lib/tailscale/tailscaled.state";
/// The package with its programs.
pub const PACKAGE: &str = "tailscale";
const UNIT: &str = "paritas-tailscale.service";
/// The unit of a login that waits for the user.
const LOGIN_UNIT: &str = "paritas-tailscale-login.service";
/// A key to log in with, for as long as that takes.
const KEY_FILE: &str = "/run/paritas/tailscale-key";
/// The most of the other devices that are listed.
const MOST_PEERS: usize = 200;

/// Said where it is not managed.
pub const NOT_MANAGED: &str = "Tailscale is run by Paritas on the Paritas OS only: on another \
     system, install it as that system does";

fn yes() -> bool {
    true
}

/// What the user chooses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleSettings {
    /// Whether it is on.
    #[serde(default)]
    pub enabled: bool,
    /// Use the names its network gives devices (MagicDNS).
    #[serde(default = "yes")]
    pub names: bool,
    /// Networks here that the other devices may reach through the server:
    /// `192.168.1.0/24`.
    #[serde(default)]
    pub routes: Vec<String>,
    /// Offer to be the other devices' way to the internet.
    #[serde(default)]
    pub exit_node: bool,
    /// The coordination server, if not Tailscale's own: a Headscale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

impl Default for TailscaleSettings {
    fn default() -> TailscaleSettings {
        TailscaleSettings {
            enabled: false,
            names: true,
            routes: Vec::new(),
            exit_node: false,
            server: None,
        }
    }
}

/// Another device of the network.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    /// Its name.
    pub name: String,
    /// Its address there.
    pub address: String,
    /// Its system: `windows`, `iOS`.
    pub os: String,
    /// Whether it is connected.
    pub online: bool,
    /// How the two reach each other, if they do now: `direct`, or `relay`
    /// (through Tailscale's servers, slower).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// Tailscale as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleInfo {
    /// Why it cannot run here, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The settings.
    pub settings: TailscaleSettings,
    /// `off`, `starting`, `login` (waits for one), `approval` (an
    /// administrator of the network has to let it in) or `on`.
    pub state: String,
    /// Where to log in, while it waits for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_url: Option<String>,
    /// The programs' version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The server's name there: `tower.example.ts.net`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The server's addresses there.
    #[serde(default)]
    pub addresses: Vec<String>,
    /// The network it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// When it has to log in again, as given: `2027-06-01T10:00:00Z`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    /// Those of the routes, and the exit node (`0.0.0.0/0`), that the
    /// network's administrator has not approved.
    #[serde(default)]
    pub waiting: Vec<String>,
    /// What it says is wrong.
    #[serde(default)]
    pub health: Vec<String>,
    /// The other devices, those connected first.
    #[serde(default)]
    pub peers: Vec<Peer>,
    /// The networks the server is on, to choose routes from.
    #[serde(default)]
    pub here: Vec<String>,
    /// Why the last thing done failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The subnet an address with a prefix length is in: `192.168.1.10/24` →
/// `192.168.1.0/24`.
fn subnet(cidr: &str) -> Option<String> {
    let (ip, bits) = cidr.trim().split_once('/')?;
    let bits: u32 = bits.parse().ok()?;
    match ip.parse().ok()? {
        std::net::IpAddr::V4(ip) if bits <= 32 => {
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            Some(format!(
                "{}/{bits}",
                std::net::Ipv4Addr::from(u32::from(ip) & mask)
            ))
        }
        std::net::IpAddr::V6(ip) if bits <= 128 => {
            let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
            Some(format!(
                "{}/{bits}",
                std::net::Ipv6Addr::from(u128::from(ip) & mask)
            ))
        }
        _ => None,
    }
}

impl TailscaleSettings {
    /// Checks, and tidies, what the user gave.
    pub fn check(&mut self) -> Result<(), String> {
        const MOST: usize = 32;
        let mut routes = Vec::new();
        for r in self
            .routes
            .iter()
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
        {
            let net = subnet(r)
                .ok_or_else(|| format!("{r:?} is not a network, such as 192.168.1.0/24"))?;
            if net.ends_with("/0") {
                return Err("a route to everything is what an exit node is: choose that".into());
            }
            if !routes.contains(&net) {
                routes.push(net);
            }
        }
        if routes.len() > MOST {
            return Err(format!("at most {MOST} networks"));
        }
        self.routes = routes;
        self.server = self
            .server
            .take()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty());
        if let Some(s) = &self.server {
            let rest = s.strip_prefix("https://").or(s.strip_prefix("http://"));
            let ok = rest.is_some_and(|r| {
                !r.is_empty()
                    && r.chars()
                        .all(|c| c.is_ascii_alphanumeric() || ".-:[]/_~".contains(c))
            });
            if !ok {
                return Err(format!(
                    "{s:?} is not a server's address, such as https://headscale.example.com"
                ));
            }
        }
        Ok(())
    }

    /// `tailscale up` with all of them: what is not given is as it is at
    /// first (`--reset`).
    fn up(&self) -> Vec<String> {
        let mut args = vec![
            "up".to_string(),
            "--reset".into(),
            format!("--accept-dns={}", self.names),
            format!("--advertise-routes={}", self.routes.join(",")),
            format!("--advertise-exit-node={}", self.exit_node),
        ];
        if let Some(s) = &self.server {
            args.push(format!("--login-server={s}"));
        }
        args
    }
}

/// Text from the daemon, some of it others' words: one short line.
fn line(v: &Value) -> Option<String> {
    let t: String = v
        .as_str()?
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    Some(t.trim().trim_end_matches('.').to_string()).filter(|t| !t.is_empty())
}

fn lines(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(line)
        .collect()
}

/// What `tailscale status --json` says.
fn read_status(s: &Value, settings: &TailscaleSettings) -> TailscaleInfo {
    let me = &s["Self"];
    let state = match s["BackendState"].as_str() {
        Some("Running") => "on",
        Some("NeedsLogin" | "Stopped") => "login",
        Some("NeedsMachineAuth") => "approval",
        _ => "starting",
    };
    // Approved ones are among the addresses the network sends here.
    let approved = lines(&me["AllowedIPs"]);
    let mut asked = settings.routes.clone();
    if settings.exit_node {
        asked.push("0.0.0.0/0".into());
    }
    let mut peers: Vec<Peer> = s["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|p| p.values())
        .filter_map(|p| {
            let short = |n: String| n.split('.').next().unwrap_or_default().to_string();
            let online = p["Online"] == true;
            let active = online && p["Active"] == true;
            Some(Peer {
                name: line(&p["DNSName"]).map(short).or(line(&p["HostName"]))?,
                address: lines(&p["TailscaleIPs"]).into_iter().next()?,
                os: line(&p["OS"]).unwrap_or_default(),
                online,
                by: active.then(|| match line(&p["CurAddr"]) {
                    Some(_) => "direct".to_string(),
                    None => "relay".to_string(),
                }),
            })
        })
        .collect();
    peers.sort_by(|a, b| (!a.online, &a.name).cmp(&(!b.online, &b.name)));
    peers.truncate(MOST_PEERS);
    let on = state == "on";
    TailscaleInfo {
        state: state.into(),
        // Shown as a link: nothing but a web address is.
        login_url: line(&s["AuthURL"]).filter(|u| {
            state == "login" && (u.starts_with("https://") || u.starts_with("http://"))
        }),
        version: line(&s["Version"]).map(|v| v.split('-').next().unwrap_or_default().to_string()),
        name: line(&me["DNSName"]).filter(|_| on),
        addresses: if on {
            lines(&s["TailscaleIPs"])
        } else {
            Vec::new()
        },
        network: line(&s["CurrentTailnet"]["Name"]).filter(|_| on),
        expires: line(&me["KeyExpiry"]).filter(|_| on),
        waiting: if on {
            asked
                .into_iter()
                .filter(|r| !approved.contains(r))
                .collect()
        } else {
            Vec::new()
        },
        health: lines(&s["Health"]),
        peers,
        ..TailscaleInfo::default()
    }
}

/// Tailscale, for the server.
pub struct Tailscale {
    /// Where the settings are; `None` where it is not managed.
    config: Option<PathBuf>,
    programs: Box<dyn Programs>,
    /// One change at a time; holds why the last one failed.
    state: Mutex<Option<String>>,
}

impl Default for Tailscale {
    /// Not managed: every change is refused.
    fn default() -> Tailscale {
        Tailscale::new(None)
    }
}

impl std::fmt::Debug for Tailscale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tailscale")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Answers a request about Tailscale, or gives it back.
pub fn answer(
    tailscale: &Tailscale,
    packages: &Packages,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::Tailscale => Response::Tailscale(Box::new(tailscale.info())),
        Request::SetTailscale { settings } => done(tailscale.set(packages, settings)),
        Request::TailscaleLogin { key } => done(tailscale.login(key.as_deref())),
        Request::TailscaleLogout => done(tailscale.logout()),
        // Its programs stay while it is on.
        Request::RemovePackage { name } if name == PACKAGE && tailscale.settings().enabled => {
            Response::Error(
                "Tailscale is on: turn it off first (Settings › Remote Access, or paritas \
                 tailscale off)"
                    .into(),
            )
        }
        other => return Err(Box::new(other)),
    })
}

impl Tailscale {
    /// Tailscale with its settings in `config` (`None`: not managed here).
    pub fn new(config: Option<PathBuf>) -> Tailscale {
        Tailscale::with_programs(config, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(config: Option<PathBuf>, programs: Box<dyn Programs>) -> Tailscale {
        Tailscale {
            config,
            programs,
            state: Mutex::new(None),
        }
    }

    fn settings(&self) -> TailscaleSettings {
        self.config
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default()
    }

    fn save(&self, settings: &TailscaleSettings) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        let text = serde_json::to_vec_pretty(settings).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn kept(&self) -> Option<PathBuf> {
        Some(self.config.as_ref()?.with_file_name(KEPT))
    }

    /// Runs `tailscale` with `args`.
    fn run(&self, args: &[&str]) -> Result<String, String> {
        self.programs.run("tailscale", args)
    }

    fn status(&self) -> Option<Value> {
        serde_json::from_str(&self.run(&["status", "--json"]).ok()?).ok()
    }

    fn active(&self) -> bool {
        self.programs
            .run("systemctl", &["is-active", "--quiet", UNIT])
            .is_ok()
    }

    /// The networks the server's interfaces are on.
    fn here(&self) -> Vec<String> {
        let args = ["-d", "-j", "address", "show"];
        let found =
            crate::system::interfaces_in(&self.programs.run("ip", &args).unwrap_or_default());
        let mut out: Vec<String> = found
            .iter()
            .flat_map(|i| &i.addresses)
            // IPv4: what a home network's devices are known by.
            .filter(|a| !a.contains(':') && !a.starts_with("169.254."))
            .filter_map(|a| subnet(a))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Tailscale as it is.
    pub fn info(&self) -> TailscaleInfo {
        let settings = self.settings();
        let base = TailscaleInfo {
            unavailable: self.config.is_none().then(|| NOT_MANAGED.to_string()),
            state: "off".into(),
            here: self.here(),
            // Not waited for: a change under way takes a while.
            error: self.state.try_lock().ok().and_then(|e| e.clone()),
            ..TailscaleInfo::default()
        };
        let mut info = if !settings.enabled || self.config.is_none() {
            base
        } else {
            let now = self.status();
            let read = now.map_or_else(
                || TailscaleInfo {
                    state: "starting".into(),
                    ..TailscaleInfo::default()
                },
                |s| read_status(&s, &settings),
            );
            TailscaleInfo {
                here: base.here,
                error: base.error,
                ..read
            }
        };
        info.settings = settings;
        info
    }

    /// Puts back what the daemon knew, unless it has a file: after a start
    /// of the system it has none.
    fn restore(&self) -> Result<(), String> {
        let own = self.programs.host(Path::new(STATE));
        let kept = self.kept().ok_or(NOT_MANAGED)?;
        if own.exists() {
            return Ok(());
        }
        let Some(known) = crate::record::load::<Value>(&kept) else {
            return Ok(());
        };
        let text = serde_json::to_vec(&known).expect("serialises");
        crate::record::save(&own, &text).map_err(|e| format!("{STATE}: {e}"))
    }

    /// Keeps what the daemon knows on the stick, if that changed.
    pub fn keep(&self) {
        let (Some(kept), true) = (self.kept(), self.settings().enabled) else {
            return;
        };
        let own = self.programs.host(Path::new(STATE));
        // Whole, as the daemon renames it into place; and parsed, so that
        // nothing broken replaces what is good.
        let Some(known) = std::fs::read(own)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .filter(|v| v.as_object().is_some_and(|o| !o.is_empty()))
        else {
            return;
        };
        if crate::record::load::<Value>(&kept).as_ref() != Some(&known) {
            let text = serde_json::to_vec(&known).expect("serialises");
            if let Err(e) = crate::record::save(&kept, &text) {
                eprintln!("paritasd: Tailscale's identity was not kept: {e}");
            }
        }
    }

    /// Lets packets through for the routes, or the exit node, offered.
    fn forward(&self, settings: &TailscaleSettings) -> Result<(), String> {
        if settings.routes.is_empty() && !settings.exit_node {
            return Ok(());
        }
        self.programs
            .run("sysctl", &["-qw", "net.ipv4.ip_forward=1"])?;
        if settings.exit_node || settings.routes.iter().any(|r| r.contains(':')) {
            self.programs
                .run("sysctl", &["-qw", "net.ipv6.conf.all.forwarding=1"])?;
        }
        Ok(())
    }

    fn start_daemon(&self, settings: &TailscaleSettings) -> Result<(), String> {
        self.restore()?;
        self.forward(settings)?;
        self.programs.run("systemctl", &["start", UNIT]).map(drop)
    }

    /// At the server's start: has it run if it is on. Returns what to tell
    /// the user, if that did not work.
    pub fn start(&self) -> Option<String> {
        self.config.as_ref()?;
        let settings = self.settings();
        if !settings.enabled {
            return None;
        }
        let mut state = self.state.lock().unwrap();
        *state = self.start_daemon(&settings).err();
        state.clone()
    }

    /// The state it is in, once it is in one: soon after its start.
    fn settled(&self) -> Result<String, String> {
        for _ in 0..40 {
            if let Some(s) = self.status() {
                match s["BackendState"].as_str() {
                    None | Some("NoState" | "Starting") => {}
                    Some(state) => return Ok(state.to_string()),
                }
            }
            std::thread::sleep(self.programs.patience(Duration::from_millis(500)));
        }
        Err("it does not answer: `journalctl -u paritas-tailscale` may say why".into())
    }

    /// Changes the settings, and turns it on or off.
    pub fn set(
        &self,
        packages: &Packages,
        mut settings: TailscaleSettings,
    ) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        settings.check()?;
        let mut error = self.state.lock().unwrap();
        let old = self.settings();
        if !settings.enabled {
            if old.enabled {
                self.keep();
            }
            self.save(&settings)?;
            *error = None;
            let _ = self.programs.run("systemctl", &["stop", LOGIN_UNIT]);
            self.programs.run("systemctl", &["stop", UNIT])?;
            return Ok("Tailscale is off: it is still logged in, for when it is on again".into());
        }
        // Its login is with one server: another knows nothing of it.
        if old.server != settings.server && self.active() {
            let _ = self.run(&["logout"]);
        }
        let there = packages.info().packages;
        if !there.iter().any(|p| p.package.name == PACKAGE && p.active) {
            packages.install(PACKAGE)?;
        }
        self.start_daemon(&settings)
            .map_err(|e| format!("Tailscale did not start: {e}"))?;
        self.save(&settings)?;
        *error = None;
        let state = self.settled()?;
        if state == "NeedsLogin" {
            self.ask_login(&settings)?;
            return Ok("Tailscale is on: log in to add this server to your network".into());
        }
        self.up(&settings, None)?;
        self.keep();
        Ok("Tailscale is set".into())
    }

    /// Has it use `settings`, logged in already or with `key`.
    fn up(&self, settings: &TailscaleSettings, key: Option<&str>) -> Result<(), String> {
        let mut args = settings.up();
        args.push("--timeout=30s".into());
        if key.is_some() {
            args.push(format!("--auth-key=file:{KEY_FILE}"));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run(&args).map(drop)
    }

    /// Starts a login in the browser: it waits, in a unit of its own, for
    /// the user, and the status says where to go.
    fn ask_login(&self, settings: &TailscaleSettings) -> Result<(), String> {
        let _ = self.programs.run("systemctl", &["stop", LOGIN_UNIT]);
        let unit = format!("--unit={LOGIN_UNIT}");
        let mut args = vec![
            unit.as_str(),
            "--collect",
            "--quiet",
            "--property=RuntimeMaxSec=1h",
            "tailscale",
        ];
        let up = settings.up();
        args.extend(up.iter().map(String::as_str));
        self.programs.run("systemd-run", &args).map(drop)
    }

    /// Logs in: with a key made for that in Tailscale's administration, or
    /// else in the browser, where the status says.
    pub fn login(&self, key: Option<&str>) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let settings = self.settings();
        if !settings.enabled {
            return Err("Tailscale is off: turn it on first".into());
        }
        let _one = self.state.lock().unwrap();
        self.settled()?;
        let Some(key) = key.map(str::trim).filter(|k| !k.is_empty()) else {
            self.ask_login(&settings)?;
            return Ok("open the address shown to log in".into());
        };
        if key.len() > 500 || !key.chars().all(|c| c.is_ascii_graphic()) {
            return Err("that is not a key: copy it whole".into());
        }
        let _ = self.programs.run("systemctl", &["stop", LOGIN_UNIT]);
        // In a file only root reads, not among the arguments all see.
        self.programs.write(Path::new(KEY_FILE), key)?;
        let mut result = self.up(&settings, Some(key));
        // The daemon may still be telling of a wrong key tried just before.
        if result.as_ref().is_err_and(|e| e.contains("invalid")) {
            std::thread::sleep(self.programs.patience(Duration::from_secs(3)));
            result = self.up(&settings, Some(key));
        }
        let file = self.programs.host(Path::new(KEY_FILE));
        let _ = std::fs::remove_file(crate::record::tmp_of(&file));
        let _ = std::fs::remove_file(&file);
        result.map_err(|e| {
            // Never the key itself, whatever it says.
            format!("it did not log in: {}", e.replace(key, "(the key)"))
        })?;
        self.keep();
        Ok("this server is in your network".into())
    }

    /// Logs out: the server leaves the network, and has to log in again.
    pub fn logout(&self) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        if !self.settings().enabled {
            return Err("Tailscale is off: turn it on to log out".into());
        }
        let _one = self.state.lock().unwrap();
        let _ = self.programs.run("systemctl", &["stop", LOGIN_UNIT]);
        self.run(&["logout"])?;
        self.keep();
        Ok("this server has left your network".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[cfg(unix)]
    use std::sync::Arc;

    fn status() -> Value {
        json!({
            "Version": "1.106.6-tabc-gdef", "BackendState": "Running", "AuthURL": "",
            "TailscaleIPs": ["100.64.0.5", "fd7a:115c:a1e0::5"],
            "Self": {
                "HostName": "tower", "DNSName": "tower.example.ts.net.",
                "AllowedIPs": ["100.64.0.5/32", "fd7a:115c:a1e0::5/128", "192.168.1.0/24"],
                "KeyExpiry": "2027-06-01T10:00:00Z",
            },
            "Health": ["Some peers are advertising routes"],
            "CurrentTailnet": {"Name": "example.com"},
            "Peer": {
                "k1": {"DNSName": "phone.example.ts.net.", "OS": "iOS", "TailscaleIPs": ["100.64.0.7"], "Online": false},
                "k2": {"DNSName": "laptop.example.ts.net.", "OS": "windows", "TailscaleIPs": ["100.64.0.6"],
                       "Online": true, "Active": true, "CurAddr": "192.0.2.8:41641"},
                "k3": {"HostName": "shed\u{1b}[31m", "DNSName": "", "OS": "linux", "TailscaleIPs": ["100.64.0.8"],
                       "Online": true, "Active": true, "CurAddr": "", "Relay": "fra"},
            },
        })
    }

    #[test]
    fn what_it_says() {
        let settings = TailscaleSettings {
            enabled: true,
            routes: vec!["192.168.1.0/24".into(), "10.0.20.0/24".into()],
            exit_node: true,
            ..TailscaleSettings::default()
        };
        let i = read_status(&status(), &settings);
        assert_eq!(i.state, "on");
        assert_eq!(i.version.as_deref(), Some("1.106.6"));
        assert_eq!(i.name.as_deref(), Some("tower.example.ts.net"));
        assert_eq!(i.waiting, ["10.0.20.0/24", "0.0.0.0/0"]);
        let peers: Vec<_> = i
            .peers
            .iter()
            .map(|p| (p.name.as_str(), p.online, p.by.as_deref()))
            .collect();
        assert_eq!(
            peers,
            [
                ("laptop", true, Some("direct")),
                ("shed[31m", true, Some("relay")),
                ("phone", false, None)
            ]
        );
        let mut s = status();
        s["BackendState"] = "NeedsLogin".into();
        s["AuthURL"] = "https://login.tailscale.com/a/123".into();
        let i = read_status(&s, &settings);
        assert_eq!(i.state, "login");
        assert!(i.login_url.is_some() && i.addresses.is_empty() && i.name.is_none());
        s["AuthURL"] = "javascript:alert(1)".into();
        assert_eq!(read_status(&s, &settings).login_url, None);
        assert_eq!(read_status(&json!({}), &settings).state, "starting");
    }

    #[test]
    fn what_is_refused() {
        let with = |f: &dyn Fn(&mut TailscaleSettings)| {
            let mut s = TailscaleSettings::default();
            f(&mut s);
            s.check().map(|()| s)
        };
        let s = with(&|s| {
            s.routes = vec![
                " 192.168.1.10/24".into(),
                "192.168.1.0/24".into(),
                "".into(),
            ];
            s.server = Some("https://hs.example.com/ ".into());
        })
        .unwrap();
        assert_eq!(s.routes, ["192.168.1.0/24"]);
        assert_eq!(s.server.as_deref(), Some("https://hs.example.com"));
        assert_eq!(subnet("fd00::1:5/112").as_deref(), Some("fd00::1:0/112"));
        for bad in [
            "192.168.1.0",
            "0.0.0.0/0",
            "::/0",
            "x/24",
            "10.0.0.0/33",
            "--ssh",
        ] {
            assert!(with(&|s| s.routes = vec![bad.into()]).is_err(), "{bad}");
        }
        for bad in [
            "hs.example.com",
            "file:///etc",
            "https://",
            "https://a b",
            "https://a?x=1",
        ] {
            assert!(with(&|s| s.server = Some(bad.into())).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[derive(Clone)]
    struct Fake {
        root: PathBuf,
        ran: Arc<Mutex<Vec<String>>>,
        backend: Arc<Mutex<String>>,
        up: Arc<Mutex<bool>>,
        key_seen: Arc<Mutex<String>>,
    }

    #[cfg(unix)]
    impl Programs for Fake {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            let line = format!("{program} {}", args.join(" "));
            self.ran.lock().unwrap().push(line.clone());
            let own = self.host(Path::new(STATE));
            match (program, args) {
                ("systemctl", ["is-active", ..]) => {
                    return self.up.lock().unwrap().then(String::new).ok_or("no".into());
                }
                ("systemctl", ["start", u]) if *u == UNIT => {
                    *self.up.lock().unwrap() = true;
                    let known = own.exists();
                    *self.backend.lock().unwrap() =
                        if known { "Running" } else { "NeedsLogin" }.into();
                }
                ("systemctl", ["stop", u]) if *u == UNIT => *self.up.lock().unwrap() = false,
                ("systemd-sysext", _) => {
                    let shown = self.host(Path::new("/usr/lib/extension-release.d"));
                    std::fs::create_dir_all(&shown).unwrap();
                    std::fs::write(shown.join("extension-release.paritas-tailscale"), "").unwrap();
                }
                ("tailscale", ["status", ..]) => {
                    if !*self.up.lock().unwrap() {
                        return Err("not running".into());
                    }
                    let mut s = status();
                    s["BackendState"] = self.backend.lock().unwrap().clone().into();
                    return Ok(s.to_string());
                }
                ("tailscale", ["up", ..]) => {
                    if let Some(f) = args.iter().find_map(|a| a.strip_prefix("--auth-key=file:")) {
                        let key = std::fs::read_to_string(self.host(Path::new(f))).unwrap();
                        *self.key_seen.lock().unwrap() = key.clone();
                        if key == "tskey-bad" {
                            return Err(format!("invalid key {key}"));
                        }
                    }
                    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
                    std::fs::write(&own, r#"{"_machinekey":"abc"}"#).unwrap();
                    *self.backend.lock().unwrap() = "Running".into();
                }
                ("tailscale", ["logout"]) => {
                    std::fs::write(&own, r#"{"_machinekey":"new"}"#).unwrap();
                    *self.backend.lock().unwrap() = "NeedsLogin".into();
                }
                _ => {}
            }
            Ok(String::new())
        }
        fn write(&self, path: &Path, text: &str) -> Result<(), String> {
            crate::record::save(&self.host(path), text.as_bytes()).map_err(|e| e.to_string())
        }
        fn host(&self, path: &Path) -> PathBuf {
            self.root.join(path.strip_prefix("/").unwrap_or(path))
        }
        fn mounted(&self, _: &Path) -> bool {
            true
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
        fn patience(&self, _: Duration) -> Duration {
            Duration::from_millis(1)
        }
    }

    // Paths are the system's.
    #[cfg(unix)]
    #[test]
    fn on_logged_in_and_kept() {
        let root = std::env::temp_dir().join(format!("paritas-tailscale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let fake = Fake {
            root: root.clone(),
            ran: Arc::default(),
            backend: Arc::default(),
            up: Arc::default(),
            key_seen: Arc::default(),
        };
        // The package, on the stick and in the image's list.
        let image = root.join("boot/paritas/packages/tailscale.raw");
        std::fs::create_dir_all(image.parent().unwrap()).unwrap();
        std::fs::write(&image, "programs").unwrap();
        let list = json!([{"name": "tailscale", "title": "Tailscale", "category": "Network",
            "summary": "s", "version": "1", "bytes": 8,
            "sha256": crate::update::sha256_file(&image).unwrap()}]);
        let catalog = root.join("usr/share/paritas/packages.json");
        std::fs::create_dir_all(catalog.parent().unwrap()).unwrap();
        std::fs::write(catalog, list.to_string()).unwrap();
        let packages =
            Packages::with_programs(Some(root.join("packages.json")), Box::new(fake.clone()));
        let config = root.join("stick/tailscale.json");
        let new = || Tailscale::with_programs(Some(config.clone()), Box::new(fake.clone()));
        let ran = |what: &str| {
            let ran = fake.ran.lock().unwrap();
            ran.iter().rfind(|r| r.contains(what)).cloned()
        };

        let t = new();
        assert_eq!(t.info().state, "off");
        assert!(t.login(None).unwrap_err().contains("is off"));
        assert_eq!(t.start(), None);
        assert_eq!(ran("systemctl start"), None);

        // On: its programs are laid over the system, and it asks to log in.
        let mut s = TailscaleSettings {
            enabled: true,
            routes: vec!["192.168.1.0/24".into()],
            ..TailscaleSettings::default()
        };
        assert!(t.set(&packages, s.clone()).unwrap().contains("log in"));
        assert_eq!(t.info().state, "login");
        assert!(ran("ip_forward=1").is_some() && ran("ipv6").is_none());
        let asked = ran("systemd-run").unwrap();
        assert!(asked.contains("tailscale up --reset --accept-dns=true --advertise-routes=192.168.1.0/24 --advertise-exit-node=false"), "{asked}");
        assert!(packages.info().packages[0].installed);
        let removed = answer(
            &t,
            &packages,
            crate::control::Request::RemovePackage {
                name: PACKAGE.into(),
            },
        );
        assert!(matches!(removed, Ok(crate::control::Response::Error(_))));

        // With a key, which is in no argument, no answer and no file after.
        let e = t.login(Some("tskey-bad")).unwrap_err();
        assert!(!e.contains("tskey-bad"), "{e}");
        t.login(Some(" tskey-good ")).unwrap();
        assert_eq!(*fake.key_seen.lock().unwrap(), "tskey-good");
        assert_eq!(ran("tskey"), None);
        assert_eq!(
            std::fs::read_dir(root.join("run/paritas")).unwrap().count(),
            0
        );
        assert_eq!(t.info().state, "on");

        // Its identity is on the stick, and is put back at the next start.
        let own = root.join("var/lib/tailscale/tailscaled.state");
        let kept = root.join("stick").join(KEPT);
        assert_eq!(
            crate::record::load::<Value>(&kept).unwrap()["_machinekey"],
            "abc"
        );
        std::fs::remove_file(&own).unwrap();
        *fake.up.lock().unwrap() = false;
        let t = new();
        assert_eq!(t.start(), None);
        assert_eq!(t.info().state, "on");
        assert!(own.is_file());
        // A broken file does not take its place.
        std::fs::write(&own, "{").unwrap();
        t.keep();
        assert_eq!(
            crate::record::load::<Value>(&kept).unwrap()["_machinekey"],
            "abc"
        );
        std::fs::write(&own, r#"{"_machinekey":"abc"}"#).unwrap();

        // Changed while logged in: applied at once.
        s.exit_node = true;
        assert!(t.set(&packages, s.clone()).unwrap().contains("is set"));
        assert!(
            ran("tailscale up")
                .unwrap()
                .contains("--advertise-exit-node=true")
        );
        assert!(ran("ipv6.conf.all.forwarding=1").is_some());

        t.logout().unwrap();
        assert_eq!(t.info().state, "login");
        assert_eq!(
            crate::record::load::<Value>(&kept).unwrap()["_machinekey"],
            "new"
        );
        s.enabled = false;
        t.set(&packages, s).unwrap();
        assert_eq!(t.info().state, "off");
        assert!(!*fake.up.lock().unwrap());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
