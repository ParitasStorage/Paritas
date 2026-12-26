//! A UPS (a battery the server is plugged into): how it is, and shutting
//! the server down before the battery is empty, on the Paritas OS.
//!
//! The programs are NUT's (Network UPS Tools), an optional package of the
//! release ([`crate::packages`]). For a UPS on a USB cable, its driver and
//! `upsd` run in units of their own, made here, and answer on this server
//! only; one on another computer (a NAS, a router) is asked over the
//! network. Either way `upsc` reads it every few seconds, and *this* server
//! decides, not NUT's `upsmon`: when to shut down is a setting people see,
//! and what happens is kept and sent like any other notification.
//!
//! It errs on the side of shutting down: a UPS last seen on battery that no
//! longer answers is taken for one about to end. A UPS that stops answering
//! while on mains is only told about.

use crate::docker::Programs;
use crate::notify::Level;
use crate::packages::Packages;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where the settings are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/ups.json";
/// The package with its programs.
pub const PACKAGE: &str = "nut";
const DRIVER_UNIT: &str = "paritas-ups-driver.service";
const SERVER_UNIT: &str = "paritas-ups.service";
/// NUT's settings, written here at each start.
const CONF: &str = "/run/paritas/ups";
/// Where the driver and `upsd` meet, in `/run`.
const STATE: &str = "paritas-ups";
/// The UPS's name in NUT, for one on USB.
const NAME: &str = "ups";
/// How often it is read.
const EVERY: Duration = Duration::from_secs(5);
/// No shorter power cut shuts anything down, unless the battery is low.
const GRACE: Duration = Duration::from_secs(30);
/// One on battery that says nothing for this long is about to end.
const SILENT_ON_BATTERY: Duration = Duration::from_secs(30);
/// One on mains that says nothing for this long is told about.
const SILENT: Duration = Duration::from_secs(120);

/// Said where it is not managed.
pub const NOT_MANAGED: &str =
    "a UPS is watched by Paritas on the Paritas OS only: on another system, set NUT up there";

/// Where the UPS is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// On a USB cable to this server.
    #[default]
    Usb,
    /// On another computer that runs a NUT server.
    Network,
}

/// What a scan of the USB ports found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// The driver that speaks its language: `usbhid-ups`.
    pub driver: String,
    /// Its USB vendor: `051d`.
    pub vendor: String,
    /// Its USB product: `0002`.
    pub product: String,
}

fn percent() -> u8 {
    40
}
fn minutes() -> u32 {
    5
}
fn is_zero(n: &u16) -> bool {
    *n == 0
}

/// What the user chooses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsSettings {
    /// Whether it is watched.
    #[serde(default)]
    pub enabled: bool,
    /// Where it is.
    #[serde(default)]
    pub source: Source,
    /// The other computer, for one there.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    /// Its port there; NUT's own if 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub port: u16,
    /// Its name there: `ups`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Shut down once the battery holds this much or less, in percent.
    #[serde(default = "percent")]
    pub below_percent: u8,
    /// Shut down once it lasts this many minutes or less; 0 for not.
    #[serde(default = "minutes")]
    pub below_minutes: u32,
    /// Shut down after this many minutes without power; 0 for not.
    #[serde(default)]
    pub after_minutes: u32,
    /// The one found on USB: not the user's to choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<Found>,
}

impl Default for UpsSettings {
    fn default() -> UpsSettings {
        UpsSettings {
            enabled: false,
            source: Source::Usb,
            host: String::new(),
            port: 0,
            name: String::new(),
            below_percent: percent(),
            below_minutes: minutes(),
            after_minutes: 0,
            found: None,
        }
    }
}

impl UpsSettings {
    /// Checks, and tidies, what the user gave.
    pub fn check(&mut self) -> Result<(), String> {
        self.host = self.host.trim().trim_matches(['[', ']']).to_string();
        self.name = self.name.trim().to_string();
        if !(5..=95).contains(&self.below_percent) {
            return Err("shut down at a charge from 5 to 95 percent".into());
        }
        if self.below_minutes > 240 || self.after_minutes > 1440 {
            return Err(
                "at most 240 minutes left, and at most a day (1440 minutes) without power".into(),
            );
        }
        if self.source == Source::Usb || !self.enabled {
            return Ok(());
        }
        let name = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        if self.host.is_empty() {
            return Err("give the name or address of the computer the UPS is on".into());
        }
        if self.host.len() > 253
            || self.host.starts_with('-')
            || !self.host.chars().all(|c| name(c) || c == ':')
        {
            return Err(format!(
                "{:?} is not a computer's name or address",
                self.host
            ));
        }
        if self.name.is_empty() {
            self.name = NAME.into();
        }
        if self.name.len() > 64 || self.name.starts_with('-') || !self.name.chars().all(name) {
            return Err(format!("{:?} is not a UPS's name", self.name));
        }
        Ok(())
    }

    /// How `upsc` is told which.
    fn address(&self) -> String {
        if self.source == Source::Usb {
            return format!("{NAME}@127.0.0.1");
        }
        let port = if self.port == 0 { 3493 } else { self.port };
        if self.host.contains(':') {
            format!("{}@[{}]:{port}", self.name, self.host)
        } else {
            format!("{}@{}:{port}", self.name, self.host)
        }
    }
}

/// What the UPS says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// Its maker and model.
    pub model: String,
    /// Whether it runs on its battery: the power is out.
    pub on_battery: bool,
    /// Whether it says that its battery is nearly empty.
    pub low: bool,
    /// Whether it says that its battery is worn out.
    pub replace: bool,
    /// Whether it carries more than it can.
    pub overload: bool,
    /// Whether it charges its battery.
    pub charging: bool,
    /// The battery's charge, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge: Option<u8>,
    /// How long the battery lasts, in seconds, as it reckons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_left: Option<u64>,
    /// What it carries, in percent of what it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<u16>,
    /// What it carries, in watts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watts: Option<u32>,
    /// The mains voltage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volts: Option<u32>,
}

/// The UPS as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsInfo {
    /// Why it cannot be watched here, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The settings.
    pub settings: UpsSettings,
    /// `off`, `starting`, `silent` (it does not answer), `mains`, `battery`
    /// or `stopping` (the server is being shut down).
    pub state: String,
    /// What it said last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<Reading>,
    /// How long the power has been out, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_for: Option<u64>,
    /// Why it cannot be read, or its programs did not start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One line of the UPS's text, with nothing unprintable.
fn line(v: &str) -> String {
    v.chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect::<String>()
        .trim()
        .to_string()
}

/// What `upsc` prints: `battery.charge: 100` and so on. `None` if it does
/// not say whether the power is on.
fn read(text: &str) -> Option<Reading> {
    let all: BTreeMap<&str, &str> = text
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect();
    let number = |k: &str| {
        all.get(k)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n >= 0.0)
    };
    let word = |a: &str, b: &str| {
        let found = all.get(a).or(all.get(b));
        found.map(|v| line(v)).unwrap_or_default()
    };
    let flags: Vec<&str> = all.get("ups.status")?.split_whitespace().collect();
    let has = |f: &str| flags.contains(&f);
    // Neither: it is off, or its driver waits for it.
    if !has("OL") && !has("OB") {
        return None;
    }
    let maker = word("ups.mfr", "device.mfr");
    let model = word("ups.model", "device.model");
    Some(Reading {
        model: if model.starts_with(&maker) {
            model
        } else {
            format!("{maker} {model}").trim().to_string()
        },
        on_battery: has("OB"),
        low: has("LB"),
        replace: has("RB"),
        overload: has("OVER"),
        charging: has("CHRG"),
        charge: number("battery.charge").map(|n| n.min(100.0) as u8),
        seconds_left: number("battery.runtime").map(|n| n as u64),
        load: number("ups.load").map(|n| n.min(999.0) as u16),
        watts: number("ups.realpower")
            .or_else(|| Some(number("ups.realpower.nominal")? * number("ups.load")? / 100.0))
            .map(|n| n.round() as u32),
        volts: number("input.voltage").map(|n| n.round() as u32),
    })
}

/// Why the server has to be shut down now, with the power out for `out`: if
/// it has to.
fn time_to_stop(s: &UpsSettings, r: &Reading, out: Duration) -> Option<String> {
    if !r.on_battery {
        return None;
    }
    if r.low {
        return Some("its battery is nearly empty".into());
    }
    if out < GRACE {
        return None;
    }
    if let Some(c) = r.charge.filter(|c| *c <= s.below_percent) {
        return Some(format!("its battery is down to {c}%"));
    }
    let least = u64::from(s.below_minutes) * 60;
    if let Some(left) = r.seconds_left.filter(|l| least > 0 && *l <= least) {
        return Some(format!("its battery lasts {} more", about(left)));
    }
    let most = u64::from(s.after_minutes) * 60;
    if most > 0 && out.as_secs() >= most {
        return Some(format!("the power has been out for {}", about(most)));
    }
    None
}

/// `5 minutes`, `40 seconds`.
fn about(seconds: u64) -> String {
    let (n, what) = if seconds < 90 {
        (seconds, "second")
    } else {
        (seconds / 60, "minute")
    };
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// What is told of the battery: its charge, and how long it lasts. Ends in
/// a space, or is empty.
fn holds(r: &Reading) -> String {
    match (r.charge, r.seconds_left) {
        (Some(c), Some(s)) => format!(
            "Its battery holds {c}%, enough for about {} as it reckons. ",
            about(s)
        ),
        (Some(c), None) => format!("Its battery holds {c}%. "),
        (None, Some(s)) => format!("Its battery lasts about {} as it reckons. ", about(s)),
        (None, None) => String::new(),
    }
}

impl Found {
    /// Whether the driver is a file's name, as it becomes one.
    fn ok(&self) -> bool {
        let name = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
        let hex = |s: &str| [0, 4].contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit());
        !self.driver.is_empty()
            && self.driver.chars().all(name)
            && hex(&self.vendor)
            && hex(&self.product)
    }
}

/// The UPSes `nut-scanner -U -q -P` found, one on each line:
/// `USB:driver="usbhid-ups",port="auto",vendorid="051D",productid="0002",…`.
fn scanned(text: &str) -> Vec<Found> {
    text.lines()
        .filter_map(|l| {
            let value = |key: &str| {
                let at = l.find(&format!("{key}=\""))? + key.len() + 2;
                Some(l[at..].split('"').next()?.to_string())
            };
            let found = Found {
                driver: value("driver")?,
                vendor: value("vendorid")?.to_lowercase(),
                product: value("productid")?.to_lowercase(),
            };
            found.ok().then_some(found)
        })
        .collect()
}

/// What follows from a look: what to tell, and whether to shut down.
#[derive(Debug, Default, PartialEq, Eq)]
struct Next {
    tell: Vec<(Level, &'static str, String)>,
    stop: bool,
}

/// What is known of the UPS from one look to the next.
#[derive(Debug, Default)]
struct Watched {
    reading: Option<Reading>,
    /// When it last answered.
    heard: Option<Instant>,
    /// When the power went out.
    out: Option<Instant>,
    /// When the watching began.
    since: Option<Instant>,
    told_silent: bool,
    told_worn: bool,
    told_over: bool,
    stopping: bool,
    /// Why it did not answer.
    why: Option<String>,
}

impl Watched {
    /// Takes the answer of `now`: what follows from it.
    fn hear(&mut self, s: &UpsSettings, answer: Result<Reading, String>, now: Instant) -> Next {
        let since = *self.since.get_or_insert(now);
        match answer {
            Err(why) => {
                self.why = Some(why);
                self.silent(now - self.heard.unwrap_or(since))
            }
            Ok(r) => {
                self.why = None;
                self.heard = Some(now);
                let next = self.heard_from(s, &r, now);
                self.reading = Some(r);
                next
            }
        }
    }

    /// It has not answered for `quiet`.
    fn silent(&mut self, quiet: Duration) -> Next {
        let mut next = Next::default();
        if self.stopping {
            return next;
        }
        if self.out.is_some() {
            if quiet >= SILENT_ON_BATTERY {
                self.stopping = true;
                next.stop = true;
                next.tell.push((
                    Level::Alert,
                    "The server is shutting down: the UPS is gone",
                    "The power is out, and the UPS no longer answers: its battery may be about \
                     to end. The server shuts down cleanly now. Turn it on again once the power \
                     is back."
                        .into(),
                ));
            }
        } else if quiet >= SILENT && !self.told_silent {
            self.told_silent = true;
            next.tell.push((
                Level::Warning,
                "The UPS does not answer",
                "In a power cut the server would not know to shut down. Check its cable, or the \
                 computer it is on, and Settings › UPS."
                    .into(),
            ));
        }
        next
    }

    fn heard_from(&mut self, s: &UpsSettings, r: &Reading, now: Instant) -> Next {
        let mut next = Next::default();
        let mut tell = |level, title, body: String| next.tell.push((level, title, body));
        if std::mem::take(&mut self.told_silent) {
            let text = format!("It is {}. {}", r.model, holds(r));
            tell(
                Level::Info,
                "The UPS answers again",
                text.trim().to_string(),
            );
        }
        match (r.on_battery, self.out) {
            (true, None) => {
                self.out = Some(now);
                if !self.stopping {
                    tell(
                        Level::Alert,
                        "The power is out",
                        format!(
                            "The server runs on the UPS. {}It shuts down by itself before the \
                             battery is empty.",
                            holds(r)
                        ),
                    );
                }
            }
            (false, Some(from)) => {
                self.out = None;
                if !self.stopping {
                    let text = format!(
                        "It was out for {}. {}",
                        about((now - from).as_secs()),
                        holds(r)
                    );
                    tell(Level::Info, "The power is back", text.trim().to_string());
                }
            }
            _ => {}
        }
        if r.replace && !self.told_worn {
            tell(
                Level::Warning,
                "The UPS’s battery is worn out",
                "It asks for a new battery. Until then the server may have less time than it \
                 says in a power cut, or none."
                    .into(),
            );
        }
        self.told_worn = r.replace;
        if r.overload && !self.told_over {
            tell(
                Level::Warning,
                "The UPS carries too much",
                "In a power cut it may turn off at once. Plug less into it.".into(),
            );
        }
        self.told_over = r.overload;
        let why = self
            .out
            .filter(|_| !self.stopping)
            .and_then(|from| time_to_stop(s, r, now - from));
        if let Some(why) = why {
            self.stopping = true;
            tell(
                Level::Alert,
                "The server is shutting down: the power is out",
                format!(
                    "The UPS says that {why}. The server shuts down cleanly now. Turn it on \
                     again once the power is back."
                ),
            );
            next.stop = true;
        }
        next
    }
}

/// The UPS, for the server.
pub struct Ups {
    /// Where the settings are; `None` where it is not managed.
    config: Option<PathBuf>,
    programs: Box<dyn Programs>,
    /// One change at a time; holds why its programs did not start.
    change: Mutex<Option<String>>,
    watched: Mutex<Watched>,
}

impl Default for Ups {
    /// Not managed: every change is refused.
    fn default() -> Ups {
        Ups::new(None)
    }
}

impl std::fmt::Debug for Ups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ups")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Answers a request about the UPS, or gives it back.
pub fn answer(
    ups: &Ups,
    packages: &Packages,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    Ok(match req {
        Request::Ups => Response::Ups(Box::new(ups.info())),
        Request::SetUps { settings } => match ups.set(packages, settings) {
            Ok(m) => Response::Done(m),
            Err(e) => Response::Error(e),
        },
        // Its programs stay while it is watched.
        Request::RemovePackage { name } if name == PACKAGE && ups.settings().enabled => {
            Response::Error(
                "a UPS is watched with it: turn that off first (Settings › UPS, or paritas ups \
                 off)"
                    .into(),
            )
        }
        other => return Err(Box::new(other)),
    })
}

impl Ups {
    /// A UPS with its settings in `config` (`None`: not managed here).
    pub fn new(config: Option<PathBuf>) -> Ups {
        Ups::with_programs(config, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(config: Option<PathBuf>, programs: Box<dyn Programs>) -> Ups {
        Ups {
            config,
            programs,
            change: Mutex::new(None),
            watched: Mutex::default(),
        }
    }

    fn settings(&self) -> UpsSettings {
        self.config
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default()
    }

    fn save(&self, settings: &UpsSettings) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        let text = serde_json::to_vec_pretty(settings).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// What it carries now, in watts, if it says so.
    pub fn watts(&self) -> Option<u32> {
        self.info().reading?.watts
    }

    /// The UPS as it is.
    pub fn info(&self) -> UpsInfo {
        let base = UpsInfo {
            unavailable: self.config.is_none().then(|| NOT_MANAGED.to_string()),
            settings: self.settings(),
            state: "off".into(),
            ..UpsInfo::default()
        };
        if !base.settings.enabled || self.config.is_none() {
            return base;
        }
        // Not waited for: a change under way takes a while.
        let failed = self.change.try_lock().ok().and_then(|e| e.clone());
        let w = self.watched.lock().unwrap();
        let state = match &w.reading {
            _ if w.stopping => "stopping",
            None if !w.told_silent => "starting",
            _ if w.why.is_some() => "silent",
            Some(r) if r.on_battery => "battery",
            _ => "mains",
        };
        UpsInfo {
            state: state.into(),
            reading: w.reading.clone(),
            out_for: w.out.map(|o| o.elapsed().as_secs()),
            error: failed.or_else(|| w.why.clone()),
            ..base
        }
    }

    /// Asks the UPS how it is.
    fn ask(&self, s: &UpsSettings) -> Result<Reading, String> {
        // By itself `upsc` waits for as long as the network does.
        let text = self
            .programs
            .run("timeout", &["8", "upsc", &s.address()])
            .map_err(|e| plainer(s, &e))?;
        read(&text).ok_or_else(|| "it does not say whether the power is on".into())
    }

    /// Looks for a UPS on USB.
    fn scan(&self) -> Result<Found, String> {
        let args = ["40", "nut-scanner", "-U", "-q", "-P"];
        let mut all = scanned(&self.programs.run("timeout", &args)?);
        match all.len() {
            0 => Err(
                "no UPS was found on USB: check that its data cable is plugged in here. One that \
                 another computer has can be read from there, if that runs a NUT server"
                    .into(),
            ),
            1 => Ok(all.remove(0)),
            n => Err(format!(
                "{n} UPSes are on USB: leave only the one this server is plugged into"
            )),
        }
    }

    /// Runs the driver and `upsd`, for a UPS on USB.
    fn start_nut(&self, found: &Found) -> Result<(), String> {
        if !found.ok() {
            return Err("its driver is not known: turn it off and on again".into());
        }
        self.stop_nut();
        let write = |name: &str, text: &str| self.programs.write(&Path::new(CONF).join(name), text);
        let mut conf = format!("[{NAME}]\ndriver = {}\nport = auto\n", found.driver);
        if !found.vendor.is_empty() {
            conf += &format!(
                "vendorid = {}\nproductid = {}\n",
                found.vendor, found.product
            );
        }
        write("ups.conf", &conf)?;
        write("upsd.conf", "LISTEN 127.0.0.1 3493\n")?;
        write("upsd.users", "# Nobody: it is only read, here.\n")?;
        // Root, to open its device, and nothing else root can do, but to say
        // that it is root (`-u`), which NUT does. The driver is started
        // again for as long as the UPS is unplugged.
        let common = [
            "--quiet".to_string(),
            "--collect".into(),
            format!("--setenv=NUT_CONFPATH={CONF}"),
            format!("--setenv=NUT_STATEPATH=/run/{STATE}"),
            format!("--property=RuntimeDirectory={STATE}"),
            "--property=RuntimeDirectoryMode=0700".into(),
            "--property=RuntimeDirectoryPreserve=yes".into(),
            "--property=Restart=always".into(),
            "--property=RestartSec=5".into(),
            "--property=StartLimitIntervalSec=0".into(),
            "--property=CapabilityBoundingSet=CAP_SETUID CAP_SETGID".into(),
            "--property=NoNewPrivileges=yes".into(),
            "--property=ProtectSystem=strict".into(),
            "--property=ProtectHome=yes".into(),
            "--property=PrivateTmp=yes".into(),
            "--property=DevicePolicy=closed".into(),
        ];
        let run = |unit: &str, words: &str, more: &[&str], command: &[&str]| {
            let unit = format!("--unit={unit}");
            let words = format!("--description=Paritas: {words}");
            let mut args = vec![unit.as_str(), words.as_str()];
            args.extend(common.iter().map(String::as_str));
            args.extend(more);
            args.push("--");
            args.extend(command);
            self.programs.run("systemd-run", &args).map(drop)
        };
        run(
            DRIVER_UNIT,
            "the UPS's driver",
            &[
                "--property=DeviceAllow=char-usb_device rw",
                "--property=RestrictAddressFamilies=AF_UNIX AF_NETLINK",
            ],
            &[
                &format!("/usr/lib/nut/{}", found.driver),
                "-a",
                NAME,
                "-F",
                "-u",
                "root",
            ],
        )?;
        run(
            SERVER_UNIT,
            "how the UPS is",
            &["--property=RestrictAddressFamilies=AF_UNIX AF_INET"],
            &["/usr/lib/nut/upsd", "-F", "-u", "root"],
        )
    }

    fn stop_nut(&self) {
        for unit in [SERVER_UNIT, DRIVER_UNIT] {
            let _ = self.programs.run("systemctl", &["stop", unit]);
        }
    }

    /// Runs what the UPS of `s` needs, if it is watched and on USB.
    fn run_for(&self, s: &UpsSettings) -> Result<(), String> {
        if !s.enabled || s.source != Source::Usb {
            return Ok(());
        }
        self.start_nut(&s.found.clone().unwrap_or_default())
    }

    /// At the server's start: has it run if it is on. Returns what to tell
    /// the user, if that did not work.
    pub fn start(&self) -> Option<String> {
        self.config.as_ref()?;
        let mut failed = self.change.lock().unwrap();
        *failed = self.run_for(&self.settings()).err();
        failed.clone()
    }

    /// Changes the settings, and turns the watching on or off.
    pub fn set(&self, packages: &Packages, mut new: UpsSettings) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        new.check()?;
        let mut failed = self.change.lock().unwrap();
        let old = self.settings();
        new.found = old.found.clone();
        if !new.enabled {
            self.save(&new)?;
            *failed = None;
            self.stop_nut();
            *self.watched.lock().unwrap() = Watched::default();
            return Ok(
                "the UPS is not watched: a power cut longer than its battery lasts stops the \
                 server hard"
                    .into(),
            );
        }
        let there = packages.info().packages;
        if !there.iter().any(|p| p.package.name == PACKAGE && p.active) {
            packages.install(PACKAGE)?;
        }
        // One that answers is left alone when only the rest changes.
        let same = old.enabled && old.address() == new.address();
        let answers = same && {
            let w = self.watched.lock().unwrap();
            w.reading.is_some() && w.why.is_none()
        };
        if !answers {
            if let Err(why) = self.find(&mut new) {
                // As it was, for when it is there again.
                self.stop_nut();
                let _ = self.run_for(&old);
                return Err(why);
            }
            if new.source == Source::Network {
                self.stop_nut();
            }
        }
        self.save(&new)?;
        *failed = None;
        if !answers {
            *self.watched.lock().unwrap() = Watched::default();
            self.look(&mut |_, _, _| {});
        }
        let w = self.watched.lock().unwrap();
        let model = w.reading.as_ref().map(|r| r.model.as_str());
        Ok(format!(
            "{} is watched: the server shuts down before its battery is empty",
            model.filter(|m| !m.is_empty()).unwrap_or("the UPS")
        ))
    }

    /// Finds the UPS `s` means, and waits for its first answer: a driver
    /// takes a while to know its UPS.
    fn find(&self, s: &mut UpsSettings) -> Result<Reading, String> {
        if s.source == Source::Network {
            return self.ask(s);
        }
        self.stop_nut();
        s.found = Some(self.scan()?);
        self.run_for(s)?;
        let mut why = String::new();
        for _ in 0..20 {
            std::thread::sleep(self.programs.patience(Duration::from_secs(1)));
            match self.ask(s) {
                Ok(r) => return Ok(r),
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    /// Looks at the UPS, telling what changed; shuts the server down if it
    /// is time.
    fn look(&self, tell: &mut dyn FnMut(Level, &str, &str)) {
        let s = self.settings();
        if !s.enabled || self.config.is_none() {
            return;
        }
        let answer = self.ask(&s);
        let next = self
            .watched
            .lock()
            .unwrap()
            .hear(&s, answer, Instant::now());
        for (level, title, body) in &next.tell {
            tell(*level, title, body);
        }
        if !next.stop {
            return;
        }
        eprintln!("paritasd: the power is out: shutting down");
        // Told first: sending takes a moment, and the network goes.
        std::thread::sleep(self.programs.patience(Duration::from_secs(5)));
        // systemd stops containers, machines and the array cleanly.
        if let Err(e) = self.programs.run("systemctl", &["--no-block", "poweroff"]) {
            // Tried again at the next look.
            self.watched.lock().unwrap().stopping = false;
            tell(Level::Alert, "The server did not shut down", &e);
        }
    }

    /// Watches the UPS for as long as `on` holds: on a thread of its own, so
    /// that nothing slow keeps the server from shutting down.
    pub fn watch(&self, on: &dyn Fn() -> bool, tell: &mut dyn FnMut(Level, &str, &str)) {
        while on() {
            self.look(tell);
            let looked = Instant::now();
            while on() && looked.elapsed() < EVERY {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
}

/// What `upsc` says when it cannot read it, in plainer words.
fn plainer(s: &UpsSettings, why: &str) -> String {
    let has = |w: &str| why.contains(w);
    let usb = s.source == Source::Usb;
    if has("Unknown UPS") {
        format!("there is no UPS named {} there", s.name)
    } else if usb && (has("Driver not connected") || has("Data stale")) {
        "the UPS does not answer: is its USB cable plugged in?".into()
    } else if has("Driver not connected") || has("Data stale") {
        "that computer does not reach its UPS".into()
    } else if has("Access denied") {
        "that computer lets only some read its UPS: allow this server there".into()
    } else if usb && has("Connection refused") {
        "its programs are starting".into()
    } else if has("Connection refused") {
        format!("no NUT server answers on {}", s.host)
    } else if has("No such host") {
        format!("there is no computer named {}", s.host)
    } else if has("124") {
        format!("{} does not answer", if usb { "the UPS" } else { &s.host })
    } else {
        line(why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAINS: &str = "Init SSL without certificate database\nbattery.charge: 100\n\
        battery.runtime: 1800\ndevice.mfr: Test\ndevice.model: Dummy 900\nups.load: 21\n\
        ups.realpower.nominal: 540\ninput.voltage: 230.4\nups.mfr: Test\nups.model: Dummy 900\n\
        ups.status: OL CHRG\n";

    fn battery(charge: u8, left: u64) -> Reading {
        Reading {
            model: "Test Dummy 900".into(),
            on_battery: true,
            charge: Some(charge),
            seconds_left: Some(left),
            ..Reading::default()
        }
    }

    #[test]
    fn what_it_says() {
        let r = read(MAINS).unwrap();
        assert_eq!(r.model, "Test Dummy 900");
        assert!(r.charging && !r.on_battery && !r.low);
        assert_eq!((r.charge, r.seconds_left), (Some(100), Some(1800)));
        assert_eq!((r.load, r.watts, r.volts), (Some(21), Some(113), Some(230)));
        let r = read("ups.status: OB LB RB OVER\nbattery.charge: nan\nups.load: -3\n").unwrap();
        assert!(r.on_battery && r.low && r.replace && r.overload);
        assert_eq!((r.charge, r.load, r.model.as_str()), (None, None, ""));
        // A maker named twice is said once.
        let r = read("ups.status: OL\nups.mfr: APC\nups.model: APC Back-UPS\n").unwrap();
        assert_eq!(r.model, "APC Back-UPS");
        for nothing in [
            "",
            "ups.status: WAIT\n",
            "ups.status: OFF\n",
            "battery.charge: 9\n",
        ] {
            assert_eq!(read(nothing), None, "{nothing}");
        }
        let found = scanned(
            "USB:driver=\"usbhid-ups\",port=\"auto\",vendorid=\"051D\",productid=\"0002\",\
             product=\"Back-UPS\",serial=\"x\",vendor=\"APC\"\nCannot load SNMP library\n\
             USB:driver=\"../../bin/sh\",vendorid=\"051D\",productid=\"0002\"\n",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].driver.as_str(), found[0].vendor.as_str()),
            ("usbhid-ups", "051d")
        );
    }

    #[test]
    fn when_to_stop() {
        let s = UpsSettings {
            after_minutes: 20,
            ..UpsSettings::default()
        };
        let secs = Duration::from_secs;
        let stop = |r: &Reading, out| time_to_stop(&s, r, secs(out));
        assert_eq!(stop(&battery(90, 1800), 600), None);
        // Not for a flicker, unless it says that it ends.
        assert_eq!(stop(&battery(30, 100), 10), None);
        let mut low = battery(30, 100);
        low.low = true;
        assert!(stop(&low, 0).unwrap().contains("nearly empty"));
        assert!(stop(&battery(40, 1800), 40).unwrap().contains("40%"));
        assert!(stop(&battery(90, 300), 40).unwrap().contains("5 minutes"));
        assert!(
            stop(&battery(90, 1800), 1200)
                .unwrap()
                .contains("20 minutes")
        );
        low.on_battery = false;
        assert_eq!(stop(&low, 9999), None);
        // Neither of the two, if they are turned off.
        let s = UpsSettings {
            below_minutes: 0,
            ..UpsSettings::default()
        };
        assert_eq!(time_to_stop(&s, &battery(90, 1), secs(99999)), None);
    }

    #[test]
    fn a_power_cut() {
        let s = UpsSettings::default();
        let start = Instant::now();
        let at = |n: u64| start + Duration::from_secs(n);
        let titles = |n: &Next| n.tell.iter().map(|t| t.1).collect::<Vec<_>>();
        let mains = || Ok(read(MAINS).unwrap());
        let mut w = Watched::default();
        assert_eq!(w.hear(&s, mains(), at(0)), Next::default());
        // A short one is told, and nothing more.
        let n = w.hear(&s, Ok(battery(99, 1700)), at(5));
        assert_eq!(titles(&n), ["The power is out"]);
        assert!(n.tell[0].2.contains("99%, enough for about 28 minutes"));
        assert_eq!(w.hear(&s, Ok(battery(98, 1600)), at(60)), Next::default());
        let n = w.hear(&s, mains(), at(125));
        assert_eq!(titles(&n), ["The power is back"]);
        assert!(n.tell[0].2.contains("2 minutes"));
        // A long one ends in a shutdown, asked for once.
        w.hear(&s, Ok(battery(60, 900)), at(200));
        let n = w.hear(&s, Ok(battery(39, 700)), at(300));
        assert!(n.stop && titles(&n)[0].contains("shutting down"));
        assert_eq!(w.hear(&s, Ok(battery(20, 100)), at(305)), Next::default());
        assert_eq!(w.hear(&s, Err("gone".into()), at(400)), Next::default());
    }

    #[test]
    fn one_that_is_silent() {
        let s = UpsSettings::default();
        let start = Instant::now();
        let at = |n: u64| start + Duration::from_secs(n);
        let gone = || Err("gone".to_string());
        let mut w = Watched::default();
        w.hear(&s, Ok(read(MAINS).unwrap()), at(0));
        // On mains: told once, and never a shutdown.
        assert_eq!(w.hear(&s, gone(), at(60)), Next::default());
        let n = w.hear(&s, gone(), at(130));
        assert!(!n.stop && n.tell[0].1 == "The UPS does not answer");
        assert_eq!(w.hear(&s, gone(), at(9000)), Next::default());
        let n = w.hear(&s, Ok(read(MAINS).unwrap()), at(9010));
        assert_eq!(n.tell[0].1, "The UPS answers again");
        // On battery: soon a shutdown, as it may be about to end.
        w.hear(&s, Ok(battery(80, 900)), at(9020));
        assert_eq!(w.hear(&s, gone(), at(9040)), Next::default());
        let n = w.hear(&s, gone(), at(9051));
        assert!(n.stop && n.tell[0].1.contains("the UPS is gone"));
        // One never heard from is told too.
        let mut w = Watched::default();
        w.hear(&s, gone(), at(0));
        assert_eq!(w.hear(&s, gone(), at(121)).tell.len(), 1);
    }

    #[test]
    fn what_is_refused() {
        let with = |f: &dyn Fn(&mut UpsSettings)| {
            let mut s = UpsSettings {
                enabled: true,
                source: Source::Network,
                host: " nas ".into(),
                ..UpsSettings::default()
            };
            f(&mut s);
            s.check().map(|()| s)
        };
        assert_eq!(with(&|_| {}).unwrap().address(), "ups@nas:3493");
        let s = with(&|s| {
            s.host = "[fd00::5]".into();
            s.port = 3500;
            s.name = "rack-1".into();
        });
        assert_eq!(s.unwrap().address(), "rack-1@[fd00::5]:3500");
        for bad in ["", "a b", "-x", "x@y", "a/b"] {
            assert!(with(&|s| s.host = bad.into()).is_err(), "{bad}");
        }
        for bad in ["a b", "-l", "x@y"] {
            assert!(with(&|s| s.name = bad.into()).is_err(), "{bad}");
        }
        assert!(with(&|s| s.below_percent = 2).is_err());
        assert!(with(&|s| s.below_minutes = 999).is_err());
        let off = Ups::default();
        assert_eq!(off.info().state, "off");
        assert!(off.info().unavailable.is_some());
        let r = off.set(&Packages::default(), UpsSettings::default());
        assert_eq!(r.unwrap_err(), NOT_MANAGED);
    }

    #[cfg(unix)]
    #[derive(Clone)]
    struct Fake {
        root: PathBuf,
        ran: std::sync::Arc<Mutex<Vec<String>>>,
        /// What `upsc` and `nut-scanner` say.
        says: std::sync::Arc<Mutex<(String, String)>>,
    }

    #[cfg(unix)]
    impl Programs for Fake {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            let line = format!("{program} {}", args.join(" "));
            self.ran.lock().unwrap().push(line);
            let says = self.says.lock().unwrap().clone();
            match (program, args) {
                ("timeout", [_, "upsc", ..]) if says.0.starts_with("Error") => Err(says.0),
                ("timeout", [_, "upsc", ..]) => Ok(says.0),
                ("timeout", [_, "nut-scanner", ..]) => Ok(says.1),
                ("systemd-sysext", _) => {
                    let shown = self.host(Path::new("/usr/lib/extension-release.d"));
                    std::fs::create_dir_all(&shown).unwrap();
                    std::fs::write(shown.join("extension-release.paritas-nut"), "").unwrap();
                    Ok(String::new())
                }
                _ => Ok(String::new()),
            }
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
    fn found_watched_and_acted_on() {
        let root = std::env::temp_dir().join(format!("paritas-ups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let fake = Fake {
            root: root.clone(),
            ran: Default::default(),
            says: Default::default(),
        };
        let image = root.join("boot/paritas/packages/nut.raw");
        std::fs::create_dir_all(image.parent().unwrap()).unwrap();
        std::fs::write(&image, "programs").unwrap();
        let list = serde_json::json!([{"name": "nut", "title": "NUT", "category": "Power",
            "summary": "s", "version": "1", "bytes": 8,
            "sha256": crate::update::sha256_file(&image).unwrap()}]);
        let catalog = root.join("usr/share/paritas/packages.json");
        std::fs::create_dir_all(catalog.parent().unwrap()).unwrap();
        std::fs::write(catalog, list.to_string()).unwrap();
        let packages =
            Packages::with_programs(Some(root.join("packages.json")), Box::new(fake.clone()));
        let config = root.join("stick/ups.json");
        let ups = Ups::with_programs(Some(config.clone()), Box::new(fake.clone()));
        let ran = |what: &str| {
            let ran = fake.ran.lock().unwrap();
            ran.iter().filter(|r| r.contains(what)).count()
        };
        let on = UpsSettings {
            enabled: true,
            ..UpsSettings::default()
        };

        // None is there: nothing is saved.
        assert!(
            ups.set(&packages, on.clone())
                .unwrap_err()
                .contains("no UPS")
        );
        assert!(!config.exists() && ups.info().state == "off");
        *fake.says.lock().unwrap() = (
            MAINS.into(),
            "USB:driver=\"usbhid-ups\",port=\"auto\",vendorid=\"051D\",productid=\"0002\"".into(),
        );
        let done = ups.set(&packages, on.clone()).unwrap();
        assert!(done.starts_with("Test Dummy 900 is watched"), "{done}");
        assert_eq!(ups.info().state, "mains");
        let conf = std::fs::read_to_string(root.join("run/paritas/ups/ups.conf")).unwrap();
        assert!(conf.contains("driver = usbhid-ups\n") && conf.contains("vendorid = 051d\n"));
        assert_eq!(ran("-- /usr/lib/nut/usbhid-ups -a ups"), 1);
        assert!(ran("-- /usr/lib/nut/upsd") == 1);

        // Another rule leaves its programs alone, and they stay installed.
        let mut other = on.clone();
        other.below_percent = 50;
        ups.set(&packages, other).unwrap();
        assert_eq!(ran("-- /usr/lib/nut/upsd"), 1);
        let req = crate::control::Request::RemovePackage { name: "nut".into() };
        let r = answer(&ups, &packages, req).unwrap();
        assert!(matches!(r, crate::control::Response::Error(e) if e.contains("watched with it")));

        // The power goes, and the battery nears its end.
        let mut told = Vec::new();
        let mut look = || ups.look(&mut |_, t, _| told.push(t.to_string()));
        fake.says.lock().unwrap().0 = "ups.status: OB\nbattery.charge: 80\n".into();
        look();
        assert_eq!((ups.info().state.as_str(), ran("poweroff")), ("battery", 0));
        fake.says.lock().unwrap().0 = "ups.status: OB LB\nbattery.charge: 9\n".into();
        look();
        look();
        assert_eq!(
            (ups.info().state.as_str(), ran("poweroff")),
            ("stopping", 1)
        );
        assert_eq!(told.len(), 2);

        // After a start of the system it runs again; off, it does not.
        let ups = Ups::with_programs(Some(config), Box::new(fake.clone()));
        assert_eq!(ups.start(), None);
        assert_eq!(ran("-- /usr/lib/nut/upsd"), 2);
        fake.says.lock().unwrap().0 = "Error: Driver not connected".into();
        ups.look(&mut |_, _, _| {});
        let info = ups.info();
        assert_eq!(info.state, "starting");
        assert!(info.error.unwrap().contains("USB cable"));
        ups.set(&packages, UpsSettings::default()).unwrap();
        assert_eq!(ups.info().state, "off");
        assert_eq!(ups.start(), None);
        assert_eq!(ran("-- /usr/lib/nut/upsd"), 2);
        let _ = std::fs::remove_dir_all(&root);
    }
}
