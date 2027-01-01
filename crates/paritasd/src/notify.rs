//! Notifications: what the server tells people about.
//!
//! Each notification is kept in a history (shown on the web page and by
//! `paritas notify list`), written to the log, and sent to the destinations
//! set up: email over SMTP, and push services (ntfy, Gotify, Pushover,
//! Telegram, Discord, Slack, or any webhook). Each destination has a least
//! level: info, warning or alert.
//!
//! What is worth a notification is found by comparing snapshots of the
//! array's state ([`changes`]): a disk going missing, protection lost or
//! regained, rebuilds starting and ending, read errors corrected from
//! parity, a disk's health getting worse or better, and disks filling up.

use crate::names::capitalise as capitalised;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// Where the notification settings are kept.
pub const DEFAULT_SETTINGS: &str = "/etc/paritas/notify.json";

/// Where the notification history is kept.
pub const DEFAULT_HISTORY: &str = "/var/lib/paritas/notifications.json";

/// Stands for a secret (a password, a token) that is set but not shown.
/// Sent back unchanged, it keeps the secret.
pub const KEPT: &str = "********";

/// How many notifications the history keeps.
const HISTORY_LEN: usize = 200;

/// How long after a destination failed it is tried again: longer after
/// each failure in a row, then every hour.
const RETRY_AFTER: [u64; 6] = [60, 120, 300, 900, 1800, 3600];

/// How long a notification that could not be sent is tried again; after
/// that it is only kept in the history.
const RETRY_FOR: u64 = 24 * 3600;

/// How long sending to one destination may take.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// How urgent a notification is.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// For the record: an array started, a rebuild finished.
    #[default]
    Info,
    /// Worth a look soon: a disk's health is worse, a disk is filling up.
    Warning,
    /// Needs action now: a disk is missing, protection is lost.
    Alert,
}

impl Level {
    /// Its name, as shown and accepted.
    pub fn name(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warning => "warning",
            Level::Alert => "alert",
        }
    }

    /// Reads a level's name.
    pub fn parse(s: &str) -> Result<Level, String> {
        match s {
            "info" => Ok(Level::Info),
            "warning" => Ok(Level::Warning),
            "alert" => Ok(Level::Alert),
            _ => Err(format!("unknown level '{s}': use info, warning or alert")),
        }
    }
}

/// One notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// Its number, unique in the history.
    pub id: u64,
    /// When it was made, in seconds since 1970.
    pub time: u64,
    /// How urgent it is.
    pub level: Level,
    /// What happened, in a line.
    pub subject: String,
    /// More about it, and what to do.
    #[serde(default)]
    pub body: String,
    /// Whether someone has seen it (marked it read).
    #[serde(default)]
    pub read: bool,
    /// The destinations it could not be sent to yet, tried again later.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsent: Vec<String>,
    /// Kept back until a time (see [`crate::quiet`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later: Option<Later>,
}

/// A notification that waits for the quiet hours to end, or for the time of
/// day at which information is sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Later {
    /// When it is sent, in seconds since 1970.
    pub at: u64,
    /// Where to.
    pub to: Vec<String>,
}

/// The history, as answered to a request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationList {
    /// Newest first.
    pub notifications: Vec<Notification>,
    /// How many are unread.
    pub unread: usize,
}

/// How the connection to the mail server is protected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Security {
    /// Plain at first, then upgraded to TLS (port 587). TLS is required.
    #[default]
    Starttls,
    /// TLS from the start (port 465).
    Tls,
    /// None (port 25): for a relay on the local network only.
    None,
}

impl Security {
    /// The usual port.
    pub fn port(self) -> u16 {
        match self {
            Security::Starttls => 587,
            Security::Tls => 465,
            Security::None => 25,
        }
    }
}

/// Sending email.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Email {
    /// The mail server (SMTP), such as `smtp.example.com`.
    pub server: String,
    /// Its port, if not the usual one for `security`.
    #[serde(default)]
    pub port: Option<u16>,
    /// How the connection is protected.
    #[serde(default)]
    pub security: Security,
    /// The user name to log in with; none if empty.
    #[serde(default)]
    pub username: String,
    /// The password to log in with (secret).
    #[serde(default)]
    pub password: String,
    /// The sender, such as `Paritas <nas@example.com>`.
    pub from: String,
    /// The recipients.
    pub to: Vec<String>,
    /// The least level sent.
    #[serde(default)]
    pub level: Level,
}

/// A push service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "service", rename_all = "snake_case")]
pub enum Service {
    /// ntfy: `url` is the topic's address, such as `https://ntfy.sh/mytopic`.
    Ntfy {
        /// The topic's address.
        url: String,
        /// An access token, for a protected topic (secret); none if empty.
        #[serde(default)]
        token: String,
    },
    /// Gotify: `url` is the server's address.
    Gotify {
        /// The server's address.
        url: String,
        /// The application token (secret).
        token: String,
    },
    /// Pushover.
    Pushover {
        /// The user (or group) key (secret).
        user: String,
        /// The application token (secret).
        token: String,
    },
    /// Telegram, through a bot.
    Telegram {
        /// The bot's token (secret).
        token: String,
        /// The chat to send to: its id, or `@channel`.
        chat: String,
    },
    /// Discord: a channel's webhook address (secret).
    Discord {
        /// The webhook's address.
        url: String,
    },
    /// Slack: an incoming webhook's address (secret).
    Slack {
        /// The webhook's address.
        url: String,
    },
    /// Any web service: each notification is posted to `url` as JSON.
    Webhook {
        /// Where to post.
        url: String,
    },
}

impl Service {
    /// Its name, as shown.
    pub fn label(&self) -> String {
        let host = |url: &str| {
            url.split_once("://")
                .map_or(url, |(_, rest)| rest)
                .split(['/', '?'])
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        match self {
            Service::Ntfy { url, .. } => format!(
                "ntfy ({})",
                url.split_once("://").map_or(url.as_str(), |(_, r)| r)
            ),
            Service::Gotify { url, .. } => format!("Gotify ({})", host(url)),
            Service::Pushover { .. } => "Pushover".into(),
            Service::Telegram { chat, .. } => format!("Telegram ({chat})"),
            Service::Discord { .. } => "Discord".into(),
            Service::Slack { .. } => "Slack".into(),
            Service::Webhook { url } => format!("webhook ({})", host(url)),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Service::Ntfy { .. } => "ntfy",
            Service::Gotify { .. } => "gotify",
            Service::Pushover { .. } => "pushover",
            Service::Telegram { .. } => "telegram",
            Service::Discord { .. } => "discord",
            Service::Slack { .. } => "slack",
            Service::Webhook { .. } => "webhook",
        }
    }

    /// Its secrets, by name.
    fn secrets_mut(&mut self) -> Vec<(&'static str, &mut String)> {
        match self {
            Service::Ntfy { token, .. } => vec![("token", token)],
            Service::Gotify { token, .. } => vec![("token", token)],
            Service::Pushover { user, token } => vec![("user key", user), ("token", token)],
            Service::Telegram { token, .. } => vec![("token", token)],
            Service::Discord { url } | Service::Slack { url } => vec![("webhook address", url)],
            Service::Webhook { .. } => Vec::new(),
        }
    }
}

/// A push destination.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Push {
    /// Its number, given when first saved: keeps its secrets across edits.
    #[serde(default)]
    pub id: u32,
    /// The service and where to send.
    #[serde(flatten)]
    pub service: Service,
    /// The least level sent.
    #[serde(default)]
    pub level: Level,
}

/// How syslog messages are sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// A datagram for each: nobody says if one is lost.
    #[default]
    Udp,
    /// A connection, each message with its length before it (RFC 6587).
    Tcp,
}

/// The facilities a message can be given as, by their numbers.
pub const FACILITIES: [(&str, u8); 10] = [
    ("user", 1),
    ("daemon", 3),
    ("local0", 16),
    ("local1", 17),
    ("local2", 18),
    ("local3", 19),
    ("local4", 20),
    ("local5", 21),
    ("local6", 22),
    ("local7", 23),
];

/// A syslog server, such as rsyslog, Graylog, Splunk or a firewall's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Syslog {
    /// Its name or address.
    pub server: String,
    /// Its port; 514 if not given.
    #[serde(default)]
    pub port: Option<u16>,
    /// How messages are sent.
    #[serde(default)]
    pub transport: Transport,
    /// What kind of sender they are filed under: one of [`FACILITIES`].
    #[serde(default = "default_facility")]
    pub facility: String,
    /// The lowest level sent.
    #[serde(default)]
    pub level: Level,
}

fn default_facility() -> String {
    "daemon".into()
}

/// Where notifications go, and when disks count as full.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Sending email, if set up.
    #[serde(default)]
    pub email: Option<Email>,
    /// Push destinations.
    #[serde(default)]
    pub push: Vec<Push>,
    /// A syslog server, if set up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syslog: Option<Syslog>,
    /// A disk this full (percent) is a warning; 0 never.
    #[serde(default = "default_usage_warning")]
    pub usage_warning: u8,
    /// A disk this full (percent) is an alert; 0 never.
    #[serde(default = "default_usage_alert")]
    pub usage_alert: u8,
    /// Hours during which only alerts are sent; the rest when they end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<crate::quiet::Quiet>,
    /// The time of day (`HH:MM`) at which information is sent, a day's
    /// together; without it, as it comes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// The certificate (PEM) of an authority of one's own, trusted beside
    /// the public ones: for a mail server or push service at home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<String>,
}

/// Most of an authority's certificate that is taken: a few of them.
const MAX_AUTHORITY: usize = 64 << 10;

fn authority_certificates(pem: &str) -> Vec<ureq::tls::Certificate<'static>> {
    ureq::tls::parse_pem(pem.as_bytes())
        .filter_map(|item| match item {
            Ok(ureq::tls::PemItem::Certificate(c)) => Some(c),
            _ => None,
        })
        .collect()
}

fn default_usage_warning() -> u8 {
    90
}

fn default_usage_alert() -> u8 {
    98
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            email: None,
            push: Vec::new(),
            syslog: None,
            usage_warning: default_usage_warning(),
            usage_alert: default_usage_alert(),
            quiet: None,
            digest: None,
            authority: None,
        }
    }
}

fn check_url(what: &str, url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| format!("{what}: the address must start with https:// (or http://)"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("{what}: '{url}' is not a web address"));
    }
    Ok(())
}

fn check_address(what: &str, address: &str) -> Result<(), String> {
    address
        .parse::<lettre::message::Mailbox>()
        .map(|_| ())
        .map_err(|_| format!("{what}: '{address}' is not an email address"))
}

impl Settings {
    /// Checks the settings, saying what is wrong.
    pub fn check(&self) -> Result<(), String> {
        if let Some(e) = &self.email {
            if e.server.is_empty()
                || !e
                    .server
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
            {
                return Err(format!("email: '{}' is not a mail server's name", e.server));
            }
            if e.port == Some(0) {
                return Err("email: the port cannot be 0".into());
            }
            check_address("email sender", &e.from)?;
            if e.to.is_empty() {
                return Err("email: give at least one recipient".into());
            }
            for to in &e.to {
                check_address("email recipient", to)?;
            }
            if e.username.is_empty() != e.password.is_empty() {
                return Err("email: give both a user name and a password, or neither".into());
            }
        }
        if let Some(s) = &self.syslog {
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
            if s.server.is_empty() || !s.server.chars().all(plain) {
                return Err(format!("syslog: '{}' is not a server's name", s.server));
            }
            if s.port == Some(0) {
                return Err("syslog: the port cannot be 0".into());
            }
            if !FACILITIES.iter().any(|(name, _)| *name == s.facility) {
                return Err(format!("syslog: '{}' is not a facility", s.facility));
            }
        }
        for p in &self.push {
            let label = p.service.kind();
            match &p.service {
                Service::Ntfy { url, .. } => {
                    check_url(label, url)?;
                    // The path after the server's name ends with the topic.
                    let path = url
                        .split_once("://")
                        .and_then(|(_, rest)| rest.split_once('/'))
                        .map_or("", |(_, path)| path.trim_end_matches('/'));
                    let topic = path.rsplit('/').next().unwrap_or_default();
                    if topic.is_empty() || topic.contains([':', '?', '#']) {
                        return Err("ntfy: the address must end with the topic, as in https://ntfy.sh/mytopic".into());
                    }
                }
                Service::Gotify { url, .. } | Service::Webhook { url } => check_url(label, url)?,
                Service::Discord { url } | Service::Slack { url } if url != KEPT => {
                    check_url(label, url)?
                }
                Service::Telegram { chat, .. } if chat.trim().is_empty() => {
                    return Err("telegram: give the chat to send to".into());
                }
                _ => {}
            }
            let mut service = p.service.clone();
            for (name, secret) in service.secrets_mut() {
                let optional = matches!(p.service, Service::Ntfy { .. });
                if secret.is_empty() && !optional {
                    return Err(format!("{label}: give its {name}"));
                }
                if secret.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(format!("{label}: its {name} cannot contain spaces"));
                }
            }
        }
        for (what, v) in [("warning", self.usage_warning), ("alert", self.usage_alert)] {
            if v > 100 {
                return Err(format!(
                    "the disk-full {what} level is a percentage: 0 to 100"
                ));
            }
        }
        if self.usage_warning > 0 && self.usage_alert > 0 && self.usage_warning >= self.usage_alert
        {
            return Err("the disk-full warning level must be below the alert level".into());
        }
        if let Some(pem) = &self.authority {
            if pem.contains("PRIVATE KEY") {
                return Err("there is a private key in it: give the certificate alone".into());
            }
            if pem.len() > MAX_AUTHORITY || authority_certificates(pem).is_empty() {
                return Err(
                    "that is no certificate of an authority: it begins with BEGIN \
                            CERTIFICATE (PEM)"
                        .into(),
                );
            }
        }
        crate::quiet::check(self.quiet.as_ref(), self.digest.as_deref())
    }

    /// How many seconds a new notification of `level` waits before it is
    /// sent; `None` if it does not.
    fn wait(&self, level: Level) -> Option<u64> {
        let now = crate::quiet::time_of_day();
        crate::quiet::wait(self.quiet.as_ref(), self.digest.as_deref(), level, now)
    }

    /// How many seconds quiet hours keep back something of `level` now.
    fn quiet_for(&self, level: Level) -> Option<u64> {
        crate::quiet::quiet_for(self.quiet.as_ref(), level, crate::quiet::time_of_day())
    }

    /// A copy with each secret set replaced by [`KEPT`], to be shown.
    pub fn redacted(&self) -> Settings {
        let mut s = self.clone();
        if let Some(e) = &mut s.email {
            if !e.password.is_empty() {
                e.password = KEPT.into();
            }
        }
        for p in &mut s.push {
            for (_, secret) in p.service.secrets_mut() {
                if !secret.is_empty() {
                    *secret = KEPT.into();
                }
            }
        }
        s
    }

    /// Puts back the secrets that `self` gives as [`KEPT`], from `old`
    /// (push destinations matched by id), and numbers new destinations.
    pub fn with_secrets_of(mut self, old: &Settings) -> Result<Settings, String> {
        if let Some(e) = &mut self.email {
            if e.password == KEPT {
                e.password = old
                    .email
                    .as_ref()
                    .map(|o| o.password.clone())
                    .filter(|p| !p.is_empty())
                    .ok_or("email: give the password again")?;
            }
        }
        let mut next = old.push.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        for p in &mut self.push {
            let before = old
                .push
                .iter()
                .find(|o| p.id != 0 && o.id == p.id && o.service.kind() == p.service.kind());
            let label = p.service.kind();
            let mut kept = before.map(|o| o.service.clone());
            let old_secrets = kept.as_mut().map(|s| {
                s.secrets_mut()
                    .into_iter()
                    .map(|(_, v)| v.clone())
                    .collect::<Vec<_>>()
            });
            for (i, (name, secret)) in p.service.secrets_mut().into_iter().enumerate() {
                if secret == KEPT {
                    *secret = old_secrets
                        .as_ref()
                        .and_then(|o| o.get(i).cloned())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| format!("{label}: give its {name} again"))?;
                }
            }
            if before.is_none() {
                p.id = next;
                next += 1;
            }
        }
        Ok(self)
    }

    /// Reads the settings at `path`; the defaults if there are none. If a
    /// power cut left them missing or broken, their copy is read (see
    /// [`crate::record`]).
    pub fn load(path: &Path) -> Result<Settings, String> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).or_else(|e| {
                crate::record::load(path).ok_or_else(|| format!("{}: {e}", path.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Writes the settings to `path`, readable by root only (they hold
    /// secrets).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut text = serde_json::to_string_pretty(self).expect("serialises");
        text.push('\n');
        write_private(path, text.as_bytes())
    }
}

/// Writes `bytes` to `path` so that a power cut cannot lose it, readable
/// by its owner only.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::record::save(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// The settings as shown: secrets hidden, with how sending last went.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyInfo {
    /// The settings, secrets replaced by [`KEPT`].
    pub settings: Settings,
    /// How the last sending to each destination went.
    pub deliveries: Vec<Delivery>,
}

/// How sending to a destination last went.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    /// The destination, as shown (`email`, `ntfy (ntfy.sh/topic)`, …).
    pub destination: String,
    /// When, in seconds since 1970.
    pub time: u64,
    /// Why it failed; `None` if it was sent.
    pub error: Option<String>,
    /// How many notifications wait to be sent there, after it failed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub waiting: usize,
    /// When they are tried next, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<u64>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// This server's name, for messages.
pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "paritas".into())
}

/// A time as `2026-12-12 14:05 UTC`.
pub fn format_time(secs: u64) -> String {
    // UTC, as `2026-12-12 14:05 UTC`; the reader's own clock may differ.
    let days = secs / 86_400;
    let rem = secs % 86_400;
    // Civil from days (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// The text sent, below the subject.
fn message_text(host: &str, n: &Notification) -> String {
    let mut text = n.body.clone();
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(&format!(
        "{} · {} · {}",
        host,
        n.level.name(),
        format_time(n.time)
    ));
    text
}

/// A client that trusts the public authorities, or `authority` alone.
fn agent(authority: Option<&str>) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig};
    let mut config = ureq::Agent::config_builder()
        .timeout_global(Some(SEND_TIMEOUT))
        .user_agent("Paritas");
    if let Some(pem) = authority {
        let certs = RootCerts::from(authority_certificates(pem));
        config = config.tls_config(TlsConfig::builder().root_certs(certs).build());
    }
    config.build().into()
}

/// Sends with the public authorities trusted, and, if the service's
/// certificate is of none of them, with `authority`. Nothing was sent then:
/// the certificate comes first.
fn trusting(
    authority: Option<&str>,
    send: impl Fn(&ureq::Agent) -> Result<(), ureq::Error>,
) -> Result<(), String> {
    match send(&agent(None)) {
        Err(e) if authority.is_some() && not_trusted(&e) => send(&agent(authority)),
        done => done,
    }
    .map_err(http_error)
}

/// Whether TLS failed, as it does with a certificate that is not trusted.
pub(crate) fn not_trusted(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => true,
        // Rustls's own, come up through a read or a write.
        ureq::Error::Io(e) => e.kind() == std::io::ErrorKind::InvalidData,
        _ => false,
    }
}

fn http_error(e: ureq::Error) -> String {
    match e {
        e if not_trusted(&e) => {
            "TLS failed: the service's certificate is not trusted (one of an authority of your own \
             can be given)"
                .into()
        }
        ureq::Error::StatusCode(401 | 403) => "refused: check the token or key".into(),
        ureq::Error::StatusCode(404) => "not found: check the address".into(),
        ureq::Error::StatusCode(code) => format!("the service answered {code}"),
        // Not the full error: it can hold the address, and some addresses
        // hold secrets.
        ureq::Error::Timeout(_) => "no answer in time".into(),
        ureq::Error::HostNotFound => "the service's address was not found (DNS)".into(),
        ureq::Error::ConnectionFailed => "cannot connect to the service".into(),
        ureq::Error::Io(e) => format!("network error: {}", e.kind()),
        other => format!("{other}"),
    }
}

fn post_json(
    url: &str,
    headers: &[(&str, &str)],
    body: serde_json::Value,
    authority: Option<&str>,
) -> Result<(), String> {
    let body = body.to_string();
    trusting(authority, |agent| {
        let mut req = agent.post(url).header("Content-Type", "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.send(&body).map(|_| ())
    })
}

/// Sends `n` to a push destination, whose certificate may be of `authority`.
pub fn send_push(
    service: &Service,
    host: &str,
    n: &Notification,
    authority: Option<&str>,
) -> Result<(), String> {
    let text = message_text(host, n);
    let title = format!("[{host}] {}", n.subject);
    match service {
        Service::Ntfy { url, token } => {
            let url = url.trim_end_matches('/');
            let (server, topic) = url.rsplit_once('/').ok_or("bad ntfy address")?;
            let auth = format!("Bearer {token}");
            let headers: Vec<(&str, &str)> = if token.is_empty() {
                Vec::new()
            } else {
                vec![("Authorization", auth.as_str())]
            };
            let (priority, tags) = match n.level {
                Level::Info => (3, "information_source"),
                Level::Warning => (4, "warning"),
                Level::Alert => (5, "rotating_light"),
            };
            post_json(
                &format!("{server}/"),
                &headers,
                serde_json::json!({
                    "topic": topic, "title": title, "message": text,
                    "priority": priority, "tags": [tags],
                }),
                authority,
            )
        }
        Service::Gotify { url, token } => post_json(
            &format!("{}/message", url.trim_end_matches('/')),
            &[("X-Gotify-Key", token)],
            serde_json::json!({
                "title": title, "message": text,
                "priority": match n.level { Level::Info => 2, Level::Warning => 5, Level::Alert => 8 },
            }),
            authority,
        ),
        Service::Pushover { user, token } => agent(None)
            .post("https://api.pushover.net/1/messages.json")
            .send_form([
                ("token", token.as_str()),
                ("user", user.as_str()),
                ("title", title.as_str()),
                ("message", text.as_str()),
                ("priority", if n.level == Level::Alert { "1" } else { "0" }),
            ])
            .map(|_| ())
            .map_err(http_error),
        Service::Telegram { token, chat } => post_json(
            &format!("https://api.telegram.org/bot{token}/sendMessage"),
            &[],
            serde_json::json!({ "chat_id": chat, "text": format!("{title}\n\n{text}") }),
            None,
        ),
        Service::Discord { url } => {
            let mut content = format!("**{title}**\n{text}");
            if content.len() > 1900 {
                let mut cut = 1900;
                while !content.is_char_boundary(cut) {
                    cut -= 1;
                }
                content.truncate(cut);
                content.push('…');
            }
            post_json(
                url,
                &[],
                serde_json::json!({ "username": "Paritas", "content": content }),
                None,
            )
        }
        Service::Slack { url } => post_json(
            url,
            &[],
            serde_json::json!({ "text": format!("*{title}*\n{text}") }),
            authority,
        ),
        Service::Webhook { url } => post_json(
            url,
            &[],
            serde_json::json!({
                "host": host, "id": n.id, "time": n.time, "level": n.level,
                "subject": n.subject, "body": n.body,
            }),
            authority,
        ),
    }
}

/// A time as syslog has it: `2026-12-12T14:05:09Z`.
fn syslog_time(secs: u64) -> String {
    let text = format_time(secs);
    let minute = text.trim_end_matches(" UTC").replace(' ', "T");
    format!("{minute}:{:02}Z", secs % 60)
}

/// `n` as a syslog message (RFC 5424), on one line: many servers keep a line
/// for each.
fn syslog_message(s: &Syslog, host: &str, n: &Notification) -> String {
    let facility = FACILITIES.iter().find(|(name, _)| *name == s.facility);
    let severity = match n.level {
        Level::Alert => 1,
        Level::Warning => 4,
        Level::Info => 6,
    };
    let priority = facility.map_or(3, |(_, n)| *n) * 8 + severity;
    // A host's name has no spaces there.
    let host: String = host
        .chars()
        .filter(char::is_ascii_graphic)
        .take(255)
        .collect();
    let host = if host.is_empty() { "-" } else { &host };
    let text = match n.body.trim() {
        "" => n.subject.clone(),
        body => format!("{}: {body}", n.subject),
    };
    let text: Vec<&str> = text.split_whitespace().collect();
    // The mark says that the text is UTF-8.
    format!(
        "<{priority}>1 {} {host} paritas - {} - \u{feff}{}",
        syslog_time(n.time),
        n.level.name(),
        text.join(" ")
    )
}

/// Sends `n` to a syslog server.
pub fn send_syslog(s: &Syslog, host: &str, n: &Notification) -> Result<(), String> {
    use std::io::Write;
    use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
            "no answer in time".to_owned()
        }
        std::io::ErrorKind::ConnectionRefused => "it takes no connections on that port".to_owned(),
        _ => format!("network error: {e}"),
    };
    let port = s.port.unwrap_or(514);
    let all = (s.server.as_str(), port).to_socket_addrs();
    let all: Vec<_> = all.map_or(Vec::new(), |a| a.collect());
    let mut message = syslog_message(s, host, n);
    let mut why = "its address was not found (DNS)".to_owned();
    for to in all {
        let sent = match s.transport {
            Transport::Udp => {
                // Every server takes this much (RFC 5426).
                let mut end = message.len().min(2048);
                while !message.is_char_boundary(end) {
                    end -= 1;
                }
                message.truncate(end);
                let own = if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
                UdpSocket::bind(own)
                    .and_then(|socket| socket.send_to(message.as_bytes(), to))
                    .map(drop)
            }
            Transport::Tcp => TcpStream::connect_timeout(&to, SEND_TIMEOUT).and_then(|mut c| {
                c.set_write_timeout(Some(SEND_TIMEOUT))?;
                c.write_all(format!("{} {message}", message.len()).as_bytes())?;
                c.flush()?;
                c.shutdown(std::net::Shutdown::Write)
            }),
        };
        match sent {
            Ok(()) => return Ok(()),
            Err(e) => why = failed(e),
        }
    }
    Err(why)
}

/// Sends `n` by email.
pub fn send_email(
    e: &Email,
    host: &str,
    n: &Notification,
    authority: Option<&str>,
) -> Result<(), String> {
    use lettre::message::{Mailbox, header::ContentType};
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
    use lettre::{Message, SmtpTransport, Transport};
    let from: Mailbox = e
        .from
        .parse()
        .map_err(|_| format!("bad sender '{}'", e.from))?;
    let mut builder = Message::builder()
        .from(from)
        .subject(format!("[{host}] {}", n.subject))
        .header(ContentType::TEXT_PLAIN);
    for to in &e.to {
        builder = builder.to(to.parse().map_err(|_| format!("bad recipient '{to}'"))?);
    }
    let message = builder
        .body(message_text(host, n))
        .map_err(|e| format!("cannot write the message: {e}"))?;
    let mut transport = match e.security {
        Security::Tls => SmtpTransport::relay(&e.server).map_err(|e| e.to_string())?,
        Security::Starttls => {
            SmtpTransport::starttls_relay(&e.server).map_err(|e| e.to_string())?
        }
        Security::None => SmtpTransport::builder_dangerous(&e.server),
    }
    .port(e.port.unwrap_or(e.security.port()))
    .timeout(Some(SEND_TIMEOUT));
    if let Some(pem) = authority.filter(|_| e.security != Security::None) {
        let trusted = Certificate::from_pem(pem.as_bytes())
            .and_then(|c| {
                TlsParameters::builder(e.server.clone())
                    .add_root_certificate(c)
                    .build()
            })
            .map_err(|e| format!("the authority's certificate: {e}"))?;
        transport = transport.tls(match e.security {
            Security::Tls => Tls::Wrapper(trusted),
            _ => Tls::Required(trusted),
        });
    }
    if !e.username.is_empty() {
        transport = transport.credentials(Credentials::new(e.username.clone(), e.password.clone()));
    }
    transport.build().send(&message).map(|_| ()).map_err(|err| {
        let text = err.to_string();
        if err.is_permanent() && text.contains("535") {
            "the mail server refused the user name or password".into()
        } else if let Some((_, why)) = text.split_once("invalid peer certificate: ") {
            // Rustls's own words, which lettre calls a network error.
            format!(
                "TLS failed: the mail server's certificate is not trusted: {why} (one of an \
                 authority of your own can be given)"
            )
        } else {
            format!("the mail server: {text}")
        }
    })
}

/// Each destination of `settings`: how it is shown (its label, which
/// names it in [`Delivery`] and [`Notification::unsent`]) and the lowest
/// level it takes.
pub fn destinations(settings: &Settings) -> Vec<(String, Level)> {
    settings
        .email
        .iter()
        .map(|e| ("email".to_owned(), e.level))
        .chain(settings.push.iter().map(|p| (p.service.label(), p.level)))
        .chain(settings.syslog.iter().map(|s| (SYSLOG.to_owned(), s.level)))
        .collect()
}

/// How the syslog server is shown among the destinations.
const SYSLOG: &str = "syslog";

/// Sends `n` to each destination in `settings` that takes its level (all
/// of them if `every`). Returns how each went.
pub fn deliver(settings: &Settings, host: &str, n: &Notification, every: bool) -> Vec<Delivery> {
    let labels: Vec<String> = destinations(settings)
        .into_iter()
        .filter(|(_, level)| every || n.level >= *level)
        .map(|(label, _)| label)
        .collect();
    deliver_to(settings, host, n, &labels)
}

/// Sends `n` to the destinations of `settings` shown as `labels`, whatever
/// the level. Returns how each went.
fn deliver_to(
    settings: &Settings,
    host: &str,
    n: &Notification,
    labels: &[String],
) -> Vec<Delivery> {
    let authority = settings.authority.as_deref();
    // Each destination in its own thread: a slow one does not hold up the
    // others.
    std::thread::scope(|s| {
        let mut sends = Vec::new();
        for label in labels {
            if label == "email" {
                if let Some(e) = &settings.email {
                    sends.push((
                        label.clone(),
                        s.spawn(move || send_email(e, host, n, authority)),
                    ));
                }
            }
            if let Some(to) = settings.syslog.as_ref().filter(|_| label == SYSLOG) {
                sends.push((label.clone(), s.spawn(move || send_syslog(to, host, n))));
            }
            for p in settings.push.iter().filter(|p| &p.service.label() == label) {
                sends.push((
                    label.clone(),
                    s.spawn(move || send_push(&p.service, host, n, authority)),
                ));
            }
        }
        sends
            .into_iter()
            .map(|(destination, send)| Delivery {
                destination,
                time: now(),
                error: send
                    .join()
                    .unwrap_or_else(|_| Err("sending failed".into()))
                    .err(),
                ..Delivery::default()
            })
            .collect()
    })
}

/// What to send for notifications that waited for their time (oldest first):
/// the one itself, or all in one.
fn waited_message(waited: &[&Notification]) -> Notification {
    if let [n] = waited {
        let mut one = (*n).clone();
        one.later = None;
        return one;
    }
    let mut body = String::new();
    for n in waited {
        body += &format!(
            "- {} ({}): {}\n",
            format_time(n.time),
            n.level.name(),
            n.subject
        );
    }
    body += "\nEach is in the notifications list, with more about it.";
    Notification {
        id: 0,
        time: now(),
        level: waited.iter().map(|n| n.level).max().unwrap_or(Level::Info),
        subject: format!("{} notifications", waited.len()),
        body,
        read: false,
        unsent: Vec::new(),
        later: None,
    }
}

/// What to send to a destination that is back, for the notifications it
/// missed (oldest first): the one itself, said to be late, or a summary.
fn catch_up_message(missed: &[&Notification]) -> Notification {
    let level = missed.iter().map(|n| n.level).max().unwrap_or(Level::Info);
    if let [n] = missed {
        let mut late = (*n).clone();
        let note = format!(
            "(Sent late: made {}, when it could not be sent.)",
            format_time(n.time)
        );
        late.body = if late.body.is_empty() {
            note
        } else {
            format!("{}\n\n{note}", late.body)
        };
        late.unsent.clear();
        return late;
    }
    let mut body = String::new();
    for n in missed {
        body += &format!(
            "- {} ({}): {}\n",
            format_time(n.time),
            n.level.name(),
            n.subject
        );
    }
    body += "\nThey could not be sent then; each is in the notifications list.";
    Notification {
        id: 0,
        time: now(),
        level,
        subject: format!("{} notifications could not be sent earlier", missed.len()),
        body,
        read: false,
        unsent: Vec::new(),
        later: None,
    }
}

/// Keeps the history and sends notifications, in the background.
pub struct Notifier {
    settings_path: Option<PathBuf>,
    history_path: Option<PathBuf>,
    state: Mutex<State>,
    queue: Mutex<Option<mpsc::Sender<Message>>>,
    /// What was last told of the array, as kept (see [`Notifier::told`]).
    told: Mutex<Option<Vec<Told>>>,
    /// Whether temperatures are told in Fahrenheit.
    fahrenheit: std::sync::atomic::AtomicBool,
}

/// To the sending thread.
enum Message {
    /// A new notification to send.
    New(Notification),
    /// Look again at what is due to be tried again.
    Wake,
}

/// What the notifications last told of an array, kept across restarts so
/// that a restart does not tell again what was told before it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Told {
    array: String,
    snapshot: Snapshot,
}

/// Of how many arrays that is kept.
const TOLD_ARRAYS: usize = 16;

/// What the file of them holds: one alone has no list around it.
fn read_told(kept: serde_json::Value) -> Vec<Told> {
    match kept {
        serde_json::Value::Array(all) => all
            .into_iter()
            .filter_map(|t| serde_json::from_value(t).ok())
            .collect(),
        one => serde_json::from_value(one).into_iter().collect(),
    }
}

/// A destination that failed: tried again at `at`.
#[derive(Clone, Copy, Debug)]
struct Retry {
    failures: u32,
    at: u64,
}

impl Retry {
    fn after(failures: u32) -> Retry {
        let i = (failures.max(1) as usize - 1).min(RETRY_AFTER.len() - 1);
        Retry {
            failures,
            at: now() + RETRY_AFTER[i],
        }
    }
}

impl std::fmt::Debug for Notifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notifier")
            .field("settings_path", &self.settings_path)
            .field("history_path", &self.history_path)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct State {
    /// Oldest first.
    history: Vec<Notification>,
    next_id: u64,
    deliveries: BTreeMap<String, Delivery>,
    /// Destinations that failed, by label: not sent to until tried again.
    retry: BTreeMap<String, Retry>,
}

impl Notifier {
    /// A notifier keeping its settings at `settings` and its history at
    /// `history`, read now.
    pub fn new(settings: PathBuf, history: PathBuf) -> Arc<Notifier> {
        let list: Vec<Notification> = crate::record::load(&history).unwrap_or_default();
        let next_id = list.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        // What could not be sent before is tried again shortly after
        // [`Notifier::resume`].
        let mut retry = BTreeMap::new();
        for label in list.iter().flat_map(|n| &n.unsent) {
            retry.insert(
                label.clone(),
                Retry {
                    failures: 1,
                    at: now() + 30,
                },
            );
        }
        Arc::new(Notifier {
            settings_path: Some(settings),
            history_path: Some(history),
            state: Mutex::new(State {
                history: list,
                next_id,
                deliveries: BTreeMap::new(),
                retry,
            }),
            queue: Mutex::new(None),
            told: Mutex::new(None),
            fahrenheit: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// A notifier that keeps its history in memory and sends nothing.
    pub fn in_memory() -> Arc<Notifier> {
        Arc::new(Notifier {
            settings_path: None,
            history_path: None,
            state: Mutex::new(State {
                next_id: 1,
                ..State::default()
            }),
            queue: Mutex::new(None),
            told: Mutex::new(None),
            fahrenheit: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn save_history(&self, state: &State) {
        if let Some(path) = &self.history_path {
            let text = serde_json::to_vec(&state.history).expect("serialises");
            if let Err(e) = write_private(path, &text) {
                eprintln!("paritasd: cannot keep the notification history: {e}");
            }
        }
    }

    /// Makes a notification: kept, logged and sent.
    pub fn notify(
        self: &Arc<Self>,
        level: Level,
        subject: impl Into<String>,
        body: impl Into<String>,
    ) {
        let n = self.keep(level, subject.into(), body.into());
        if self.settings_path.is_some() {
            self.post(Message::New(n));
        }
    }

    /// Starts trying again to send what could not be sent before (by an
    /// earlier server, or a command that ended): for the server, at start.
    pub fn resume(self: &Arc<Self>) {
        let waiting = {
            let state = self.state.lock().unwrap();
            !state.retry.is_empty() || state.history.iter().any(|n| n.later.is_some())
        };
        if self.settings_path.is_some() && waiting {
            self.post(Message::Wake);
        }
    }

    /// Makes a notification and sends it at once, waiting: for a process
    /// that ends right after. Says how sending went. What fails is tried
    /// again by the server.
    pub fn notify_now(&self, level: Level, subject: &str, body: &str) -> Vec<Delivery> {
        let n = self.keep(level, subject.into(), body.into());
        let results = match self.settings() {
            Ok(settings) => deliver(&settings, &host_name(), &n, false),
            Err(e) => vec![Delivery {
                destination: "settings".into(),
                time: now(),
                error: Some(e),
                ..Delivery::default()
            }],
        };
        self.record(&results);
        self.mark_unsent(n.id, &results);
        results
    }

    /// Has temperatures told in Fahrenheit from now on, or not.
    pub fn set_fahrenheit(&self, fahrenheit: bool) {
        self.fahrenheit
            .store(fahrenheit, std::sync::atomic::Ordering::SeqCst);
    }

    /// Adds a notification to the history, and to the log.
    fn keep(&self, level: Level, subject: String, body: String) -> Notification {
        let fahrenheit = self.fahrenheit.load(std::sync::atomic::Ordering::SeqCst);
        let (subject, body) = if fahrenheit {
            (
                crate::units::degrees(&subject, true),
                crate::units::degrees(&body, true),
            )
        } else {
            (subject, body)
        };
        let mut state = self.state.lock().unwrap();
        let n = Notification {
            id: state.next_id,
            time: now(),
            level,
            subject,
            body,
            read: false,
            unsent: Vec::new(),
            later: None,
        };
        state.next_id += 1;
        eprintln!(
            "paritasd: {}: {}{}",
            level.name(),
            n.subject,
            if n.body.is_empty() {
                String::new()
            } else {
                format!(": {}", n.body)
            }
        );
        state.history.push(n.clone());
        let excess = state.history.len().saturating_sub(HISTORY_LEN);
        state.history.drain(..excess);
        self.save_history(&state);
        n
    }

    /// Hands `message` to the sending thread, started if needed.
    fn post(self: &Arc<Self>, message: Message) {
        let mut queue = self.queue.lock().unwrap();
        if queue.is_none() {
            let (tx, rx) = mpsc::channel::<Message>();
            let me = Arc::downgrade(self);
            let spawned = std::thread::Builder::new()
                .name("notify".into())
                .spawn(move || {
                    loop {
                        let wait = match me.upgrade() {
                            Some(me) => me.next_retry_in(),
                            None => break,
                        };
                        let message = match rx.recv_timeout(wait) {
                            Ok(m) => Some(m),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        };
                        let Some(me) = me.upgrade() else { break };
                        if let Some(Message::New(n)) = message {
                            me.send_new(&n);
                        }
                        me.send_waiting();
                        me.retry_due();
                    }
                });
            if spawned.is_err() {
                eprintln!("paritasd: cannot start sending notifications");
                return;
            }
            *queue = Some(tx);
        }
        let _ = queue.as_ref().unwrap().send(message);
    }

    /// How long until a destination is due to be tried again, or a
    /// notification that waits is due to be sent.
    fn next_retry_in(&self) -> Duration {
        let state = self.state.lock().unwrap();
        let waiting = state
            .history
            .iter()
            .filter_map(|n| n.later.as_ref().map(|l| l.at));
        let next = state.retry.values().map(|r| r.at).chain(waiting).min();
        Duration::from_secs(next.map_or(3600, |at| at.saturating_sub(now()).clamp(1, 3600)))
    }

    /// Sends a new notification: not to a destination known to be failing
    /// (it waits for that one to be tried again, in order).
    fn send_new(&self, n: &Notification) {
        let settings = match self.settings() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("paritasd: notifications not sent: {e}");
                return;
            }
        };
        if let Some(wait) = settings.wait(n.level) {
            let to: Vec<String> = destinations(&settings)
                .into_iter()
                .filter(|(_, level)| n.level >= *level)
                .map(|(label, _)| label)
                .collect();
            let mut state = self.state.lock().unwrap();
            if let Some(kept) = state.history.iter_mut().find(|k| k.id == n.id) {
                if !to.is_empty() {
                    kept.later = Some(Later {
                        at: now() + wait,
                        to,
                    });
                    self.save_history(&state);
                }
            }
            return;
        }
        let (failing, labels): (Vec<String>, Vec<String>) = {
            let state = self.state.lock().unwrap();
            destinations(&settings)
                .into_iter()
                .filter(|(_, level)| n.level >= *level)
                .map(|(label, _)| label)
                .partition(|label| state.retry.contains_key(label))
        };
        let mut results = deliver_to(&settings, &host_name(), n, &labels);
        self.record(&results);
        results.extend(failing.into_iter().map(|destination| Delivery {
            destination,
            error: Some("failing: waits to be tried again".into()),
            ..Delivery::default()
        }));
        self.mark_unsent(n.id, &results);
    }

    /// Sends the notifications whose time has come, or that need not wait any
    /// more as the settings are now: to each destination, all in one.
    fn send_waiting(&self) {
        let Ok(settings) = self.settings() else {
            return;
        };
        let t = now();
        let due: Vec<Notification> = {
            let mut state = self.state.lock().unwrap();
            let due: Vec<Notification> = state
                .history
                .iter()
                .filter(|n| {
                    n.later
                        .as_ref()
                        .is_some_and(|l| l.at <= t || settings.wait(n.level).is_none())
                })
                .cloned()
                .collect();
            if due.is_empty() {
                return;
            }
            // Until they are sent, they count as not sent yet: a server that
            // ends here sends them when it is back.
            for n in &mut state.history {
                if due.iter().any(|d| d.id == n.id) {
                    if let Some(later) = n.later.take() {
                        n.unsent.extend(later.to);
                    }
                }
            }
            self.save_history(&state);
            due
        };
        let host = host_name();
        for (label, _) in destinations(&settings) {
            let to_it: Vec<&Notification> = due
                .iter()
                .filter(|n| n.later.as_ref().is_some_and(|l| l.to.contains(&label)))
                .collect();
            if to_it.is_empty() || self.state.lock().unwrap().retry.contains_key(&label) {
                // One that is failing gets them with what else it missed.
                continue;
            }
            let message = waited_message(&to_it);
            let results = deliver_to(&settings, &host, &message, std::slice::from_ref(&label));
            self.record(&results);
            let mut state = self.state.lock().unwrap();
            if results.iter().all(|d| d.error.is_none()) {
                for n in &mut state.history {
                    if to_it.iter().any(|d| d.id == n.id) {
                        n.unsent.retain(|l| l != &label);
                    }
                }
                self.save_history(&state);
            } else {
                state.retry.insert(label, Retry::after(1));
            }
        }
        // Destinations that are no longer set up.
        let known: Vec<String> = destinations(&settings)
            .into_iter()
            .map(|(l, _)| l)
            .collect();
        let mut state = self.state.lock().unwrap();
        for n in &mut state.history {
            if due.iter().any(|d| d.id == n.id) {
                n.unsent.retain(|l| known.contains(l));
            }
        }
        self.save_history(&state);
    }

    /// Notes on notification `id` the destinations of `results` that
    /// failed, and that they are to be tried again.
    fn mark_unsent(&self, id: u64, results: &[Delivery]) {
        let failed: Vec<&String> = results
            .iter()
            .filter(|d| d.error.is_some() && d.destination != "settings")
            .map(|d| &d.destination)
            .collect();
        if failed.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap();
        for label in &failed {
            if !state.retry.contains_key(*label) {
                state.retry.insert((*label).clone(), Retry::after(1));
            }
        }
        if let Some(n) = state.history.iter_mut().find(|n| n.id == id) {
            for label in failed {
                if !n.unsent.contains(label) {
                    n.unsent.push(label.clone());
                }
            }
        }
        self.save_history(&state);
    }

    /// Tries again each failing destination that is due: what it missed is
    /// sent, as a summary if there is more than one.
    fn retry_due(&self) {
        let due: Vec<String> = {
            let state = self.state.lock().unwrap();
            let t = now();
            state
                .retry
                .iter()
                .filter(|(_, r)| r.at <= t)
                .map(|(label, _)| label.clone())
                .collect()
        };
        if due.is_empty() {
            return;
        }
        let Ok(settings) = self.settings() else {
            return;
        };
        let known: Vec<String> = destinations(&settings)
            .into_iter()
            .map(|(l, _)| l)
            .collect();
        let host = host_name();
        for label in due {
            // Dropped from the settings, or nothing left to send: done.
            let missed: Vec<Notification> = {
                let mut state = self.state.lock().unwrap();
                let oldest = now().saturating_sub(RETRY_FOR);
                let mut gave_up = 0;
                for n in &mut state.history {
                    if n.unsent.contains(&label) && (!known.contains(&label) || n.time < oldest) {
                        n.unsent.retain(|l| l != &label);
                        gave_up += 1;
                    }
                }
                if gave_up > 0 {
                    eprintln!(
                        "paritasd: {gave_up} notification(s) not sent to {label}: no longer                          tried"
                    );
                    self.save_history(&state);
                }
                let missed: Vec<Notification> = state
                    .history
                    .iter()
                    .filter(|n| n.unsent.contains(&label))
                    .cloned()
                    .collect();
                if missed.is_empty() {
                    state.retry.remove(&label);
                }
                missed
            };
            if missed.is_empty() {
                continue;
            }
            let refs: Vec<&Notification> = missed.iter().collect();
            let level = refs.iter().map(|n| n.level).max().unwrap_or(Level::Info);
            if let Some(wait) = settings.quiet_for(level) {
                if let Some(r) = self.state.lock().unwrap().retry.get_mut(&label) {
                    r.at = now() + wait;
                }
                continue;
            }
            let message = catch_up_message(&refs);
            let results = deliver_to(&settings, &host, &message, std::slice::from_ref(&label));
            self.record(&results);
            let sent = results.iter().all(|d| d.error.is_none());
            let mut state = self.state.lock().unwrap();
            if sent {
                let ids: Vec<u64> = missed.iter().map(|n| n.id).collect();
                for n in state.history.iter_mut().filter(|n| ids.contains(&n.id)) {
                    n.unsent.retain(|l| l != &label);
                }
                state.retry.remove(&label);
                self.save_history(&state);
            } else {
                let failures = state.retry.get(&label).map_or(1, |r| r.failures + 1);
                state.retry.insert(label, Retry::after(failures));
            }
        }
    }

    fn record(&self, results: &[Delivery]) {
        let mut state = self.state.lock().unwrap();
        for d in results {
            if let Some(e) = &d.error {
                eprintln!("paritasd: sending to {} failed: {e}", d.destination);
            }
            state.deliveries.insert(d.destination.clone(), d.clone());
        }
    }

    /// What was last told of array `array` by an earlier server, to compare
    /// the first look with (see [`changes`]); `None` if nothing was kept, or
    /// for another array. Its counts since start are zero, as a new
    /// server's are.
    pub fn last_told(&self, array: &str) -> Option<Snapshot> {
        let mut told = self.told.lock().unwrap();
        if told.is_none() {
            let kept = crate::record::load::<serde_json::Value>(&self.told_path()?)?;
            *told = Some(read_told(kept));
        }
        let of = told.as_ref()?.iter().find(|t| t.array == array);
        of.map(|t| t.snapshot.clone())
    }

    /// Keeps `snap` as what was told of array `array`, if it says something
    /// different from what is kept (counts since start aside, and usage by
    /// the limit it is past): written seldom.
    pub fn told(&self, array: &str, snap: &Snapshot, settings: &Settings) {
        let Some(path) = self.told_path() else { return };
        let new = Told {
            array: array.to_owned(),
            snapshot: snap.as_kept(),
        };
        let mut told = self.told.lock().unwrap();
        let all = told.get_or_insert_default();
        match all.iter_mut().find(|t| t.array == new.array) {
            Some(t) if t.snapshot.same_story(&new.snapshot, settings) => return,
            Some(t) => *t = new,
            None => {
                // Of arrays long gone nothing need be kept.
                if all.len() >= TOLD_ARRAYS {
                    all.remove(0);
                }
                all.push(new);
            }
        }
        let bytes = match all.as_slice() {
            // As it always was, for a version that knows of one array.
            [one] => serde_json::to_vec(one),
            all => serde_json::to_vec(all),
        }
        .expect("serialises");
        if let Err(e) = crate::record::save(&path, &bytes) {
            eprintln!("paritasd: cannot keep what was told of the array: {e}");
        }
    }

    fn told_path(&self) -> Option<PathBuf> {
        self.history_path
            .as_ref()
            .map(|h| h.with_file_name("notified-state.json"))
    }

    /// The history, newest first.
    pub fn list(&self) -> NotificationList {
        let state = self.state.lock().unwrap();
        NotificationList {
            notifications: state.history.iter().rev().cloned().collect(),
            unread: state.history.iter().filter(|n| !n.read).count(),
        }
    }

    /// Marks notifications read: those numbered `ids`, or all.
    pub fn mark_read(&self, ids: Option<&[u64]>) -> usize {
        let mut state = self.state.lock().unwrap();
        let mut marked = 0;
        for n in &mut state.history {
            if !n.read && ids.is_none_or(|ids| ids.contains(&n.id)) {
                n.read = true;
                marked += 1;
            }
        }
        if marked > 0 {
            self.save_history(&state);
        }
        marked
    }

    /// Empties the history.
    pub fn clear(&self) -> usize {
        let mut state = self.state.lock().unwrap();
        let n = state.history.len();
        state.history.clear();
        self.save_history(&state);
        n
    }

    /// The settings (with secrets).
    pub fn settings(&self) -> Result<Settings, String> {
        match &self.settings_path {
            Some(path) => Settings::load(path),
            None => Ok(Settings::default()),
        }
    }

    /// The settings as shown, with how sending last went.
    pub fn info(&self) -> Result<NotifyInfo, String> {
        let settings = self.settings()?.redacted();
        let state = self.state.lock().unwrap();
        let deliveries = state
            .deliveries
            .values()
            .map(|d| Delivery {
                waiting: state
                    .history
                    .iter()
                    .filter(|n| n.unsent.contains(&d.destination))
                    .count(),
                retry_at: state.retry.get(&d.destination).map(|r| r.at),
                ..d.clone()
            })
            .collect();
        Ok(NotifyInfo {
            settings,
            deliveries,
        })
    }

    /// Saves new settings, keeping the secrets given as [`KEPT`].
    pub fn save_settings(&self, new: Settings) -> Result<String, String> {
        let path = self
            .settings_path
            .as_ref()
            .ok_or("notifications cannot be set up here")?;
        let new = new.with_secrets_of(&self.settings()?)?;
        new.check()?;
        new.save(path)?;
        // Destinations removed or changed no longer report old results.
        let labels: Vec<String> = destinations(&new).into_iter().map(|(l, _)| l).collect();
        self.state
            .lock()
            .unwrap()
            .deliveries
            .retain(|k, _| labels.contains(k));
        // What waited may not have to any more.
        if let Some(tx) = self.queue.lock().unwrap().as_ref() {
            let _ = tx.send(Message::Wake);
        }
        Ok("notification settings saved".into())
    }

    /// Sends a test notification now to every destination of `settings`
    /// (secrets given as [`KEPT`] taken from those saved), or of those
    /// saved; says how each went.
    pub fn test(&self, settings: Option<Settings>) -> Result<String, String> {
        let saved = self.settings()?;
        let settings = match settings {
            Some(s) => s.with_secrets_of(&saved)?,
            None => saved,
        };
        settings.check()?;
        let host = host_name();
        let n = Notification {
            id: 0,
            time: now(),
            level: Level::Info,
            subject: "Test notification".into(),
            body: format!("Paritas on {host} can reach you here."),
            read: false,
            unsent: Vec::new(),
            later: None,
        };
        let results = deliver(&settings, &host, &n, true);
        if results.is_empty() {
            return Err("nowhere to send to: set up email, a push service or syslog first".into());
        }
        self.record(&results);
        // A failing destination that works again gets what it missed now.
        {
            let mut state = self.state.lock().unwrap();
            for d in results.iter().filter(|d| d.error.is_none()) {
                if let Some(r) = state.retry.get_mut(&d.destination) {
                    r.at = now();
                }
            }
        }
        if let Some(tx) = self.queue.lock().unwrap().as_ref() {
            let _ = tx.send(Message::Wake);
        }
        let failed: Vec<String> = results
            .iter()
            .filter_map(|d| d.error.as_ref().map(|e| format!("{}: {e}", d.destination)))
            .collect();
        let sent: Vec<&str> = results
            .iter()
            .filter(|d| d.error.is_none())
            .map(|d| d.destination.as_str())
            .collect();
        if failed.is_empty() {
            Ok(format!("test sent to {}", sent.join(", ")))
        } else if sent.is_empty() {
            Err(format!("sending failed: {}", failed.join("; ")))
        } else {
            Err(format!(
                "sent to {}; failed: {}",
                sent.join(", "),
                failed.join("; ")
            ))
        }
    }
}

/// Answers the notification requests (see [`crate::control::Request`]);
/// gives back any other.
pub fn answer(
    notifier: &Arc<Notifier>,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    let count =
        |n: usize, what: &str| format!("{n} notification{} {what}", if n == 1 { "" } else { "s" });
    Ok(match req {
        Request::Notifications => Response::Notifications(notifier.list()),
        Request::ReadNotifications { ids } => {
            Response::Done(count(notifier.mark_read(ids.as_deref()), "marked read"))
        }
        Request::ClearNotifications => Response::Done(count(notifier.clear(), "cleared")),
        Request::Notify {
            level,
            subject,
            body,
        } => {
            if subject.trim().is_empty() {
                return Ok(Response::Error("give a subject".into()));
            }
            notifier.notify(level, subject.trim(), body.trim());
            Response::Done("notification made".into())
        }
        Request::NotifySettings => match notifier.info() {
            Ok(info) => Response::NotifySettings(info),
            Err(e) => Response::Error(e),
        },
        Request::SetNotifySettings { settings } => done(notifier.save_settings(settings)),
        Request::TestNotify { settings } => done(notifier.test(settings)),
        other => return Err(Box::new(other)),
    })
}

// --- What is worth a notification ---

/// A byte count in words: "512 bytes", "4.0 KiB".
fn bytes_text(n: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} byte{}", if n == 1 { "" } else { "s" });
    }
    let mut v = n as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

/// One member, as far as notifications care.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberSnap {
    /// Its name, such as `disk 2`.
    pub name: String,
    /// Its state: `active`, `missing`, `rebuilding`, …
    pub state: String,
    /// Read errors corrected since start.
    pub read_errors: u64,
    /// Failed writes retried since start.
    pub write_errors: u64,
    /// Slow I/Os since start, and the slowest in milliseconds.
    pub slow_io: (u64, u64),
    /// How many times it was slow for a while.
    #[serde(default)]
    pub slow_times: u64,
    /// Bytes lost (could not be rebuilt).
    pub lost: u64,
    /// Why it was taken out of the array, if it failed since start.
    pub failed: Option<String>,
}

/// The array, as far as notifications care.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Its members.
    pub members: Vec<MemberSnap>,
    /// How many more disks can fail without data loss; `None` if data is
    /// lost.
    pub redundancy: Option<usize>,
    /// How many parity disks it has.
    pub parity: usize,
    /// How full each mounted array device is, in percent.
    pub usage: Vec<(String, u8)>,
    /// Whether snapshots of shares keep what is deleted.
    #[serde(default)]
    pub keeps_deleted: bool,
}

impl Snapshot {
    /// The snapshot of a running array's status.
    pub fn of(status: &crate::control::ArrayStatus) -> Snapshot {
        Snapshot {
            members: status
                .members
                .iter()
                .map(|m| MemberSnap {
                    name: m.name.clone(),
                    state: m.state.clone(),
                    read_errors: m.read_errors,
                    write_errors: m.write_errors,
                    slow_io: (m.slow_io.count, m.slow_io.worst_ms),
                    slow_times: m.slow_io.times,
                    lost: m.lost.iter().map(|[a, b]| b - a).sum(),
                    failed: m.failed.clone(),
                })
                .collect(),
            redundancy: status.spare_redundancy,
            parity: status
                .members
                .iter()
                .filter(|m| m.name.starts_with("parity"))
                .count(),
            usage: status
                .devices
                .iter()
                .filter_map(|d| {
                    let s = d.space.as_ref().filter(|s| s.bytes > 0)?;
                    Some((
                        d.name.clone(),
                        (s.used.saturating_mul(100) / s.bytes).min(100) as u8,
                    ))
                })
                .collect(),
            keeps_deleted: false,
        }
    }

    /// As kept across a restart: the counts since start, which a new
    /// server starts again from zero, are zero.
    fn as_kept(&self) -> Snapshot {
        let mut s = self.clone();
        for m in &mut s.members {
            m.read_errors = 0;
            m.write_errors = 0;
            m.slow_io = (0, 0);
            m.slow_times = 0;
            m.failed = None;
        }
        s
    }

    /// Whether `other` (kept) would tell the same as this (kept): the same
    /// members in the same states, the same protection, and each device's
    /// usage past the same limit.
    fn same_story(&self, other: &Snapshot, settings: &Settings) -> bool {
        let levels = |s: &Snapshot| -> Vec<(String, u8)> {
            s.usage
                .iter()
                .map(|(d, p)| (d.clone(), usage_level(*p, settings)))
                .collect()
        };
        self.members == other.members
            && self.redundancy == other.redundancy
            && self.parity == other.parity
            && levels(self) == levels(other)
    }

    /// What a healthy array of the same members looks like: what the first
    /// snapshot is compared with, so problems found at start are told.
    fn baseline(&self) -> Snapshot {
        Snapshot {
            members: self
                .members
                .iter()
                .map(|m| MemberSnap {
                    name: m.name.clone(),
                    state: "active".into(),
                    read_errors: 0,
                    write_errors: 0,
                    slow_io: (0, 0),
                    slow_times: 0,
                    lost: 0,
                    failed: None,
                })
                .collect(),
            redundancy: Some(self.parity),
            parity: self.parity,
            usage: Vec::new(),
            keeps_deleted: false,
        }
    }
}

fn is_missing(state: &str) -> bool {
    state.starts_with("missing")
}

fn usage_level(pct: u8, s: &Settings) -> u8 {
    if s.usage_alert > 0 && pct >= s.usage_alert {
        2
    } else if s.usage_warning > 0 && pct >= s.usage_warning {
        1
    } else {
        0
    }
}

/// A notification to make: level, subject and body.
pub type Change = (Level, String, String);

/// The notification for a parity check that went through the whole array.
pub fn check_finished(r: &crate::check::Record) -> (Level, String, String) {
    use crate::check::Policy;
    let f = &r.found;
    let took = duration(r.seconds);
    let skipped = if f.skipped > 0 {
        format!(
            " {} could not be checked, because data disks there were unavailable.",
            human_bytes(f.skipped)
        )
    } else {
        String::new()
    };
    if f.mismatched == 0 {
        return (
            if f.skipped > 0 {
                Level::Warning
            } else {
                Level::Info
            },
            "Parity check finished: no errors".into(),
            format!("Parity matched the data everywhere it was checked ({took}).{skipped}"),
        );
    }
    let mut whose: Vec<String> = f
        .attributed
        .iter()
        .map(|(name, n)| format!("{n} byte(s) on {name}"))
        .collect();
    if f.unattributed > 0 {
        whose.push(format!(
            "{} byte(s) that could not be put down to one disk",
            f.unattributed
        ));
    }
    let done = match r.policy {
        Policy::Report => {
            "Nothing was changed. Check the disks' health and cables; a check with \
             `paritas check --policy repair` (or Repair on the web page) fixes them."
        }
        Policy::Rewrite => "Parity was rewritten to match the data.",
        Policy::Repair => {
            "The disk found wrong was repaired where it could be told; elsewhere \
             parity was rewritten to match the data."
        }
    };
    (
        Level::Alert,
        format!("Parity check found {} mismatched byte(s)", f.mismatched),
        format!(
            "Parity disagreed with the data in {} byte(s) ({took}): {}. {}{done}{skipped}",
            f.mismatched,
            whose.join(", "),
            r.files.as_ref().map(|f| f.told() + " ").unwrap_or_default()
        ),
    )
}

/// "1.5 GiB", "64.0 MiB", "512 B".
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// "2 h 5 min", "3 min", "40 s"; "1 d 4 h" from a day.
pub fn duration(seconds: u64) -> String {
    if seconds >= 86400 {
        return format!("{} d {} h", seconds / 86400, seconds % 86400 / 3600);
    }
    match seconds {
        s if s >= 3600 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        s if s >= 60 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

/// What changed from `old` (the first snapshot if `None`) to `new` that is
/// worth telling.
pub fn changes(old: Option<&Snapshot>, new: &Snapshot, settings: &Settings) -> Vec<Change> {
    let baseline;
    let old = match old {
        Some(o) => o,
        None => {
            baseline = new.baseline();
            &baseline
        }
    };
    let mut out: Vec<Change> = Vec::new();

    // What brings protection back: a missing disk replaced, or members
    // being rebuilt (as parity is, when an array is new) finishing.
    let missing = new.members.iter().any(|m| is_missing(&m.state));
    let rebuilding: Vec<String> = new
        .members
        .iter()
        .filter(|m| m.state == "rebuilding")
        .map(|m| capitalised(&m.name))
        .collect();
    let remedy = if missing || rebuilding.is_empty() {
        "Replace or put back the missing disk.".to_string()
    } else {
        format!(
            "{} {} being rebuilt: protection returns when that is done.",
            rebuilding.join(" and "),
            if rebuilding.len() == 1 { "is" } else { "are" }
        )
    };

    if new.redundancy != old.redundancy {
        let worse = match (old.redundancy, new.redundancy) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => b < a,
        };
        if new.parity == 0 {
            // Nothing is protected with or without the disk; that it is
            // missing, or back, is told below.
        } else if worse {
            out.push(match new.redundancy {
                None => (
                    Level::Alert,
                    "Data lost: more disks are missing than parity can cover".into(),
                    "Put the missing disks back if they still work. Until then the data \
                     of the missing data disks cannot be read."
                        .into(),
                ),
                Some(0) => (
                    Level::Alert,
                    "The array is unprotected".into(),
                    format!("Another disk failure loses data. {remedy}"),
                ),
                Some(n) => (
                    Level::Warning,
                    format!(
                        "The array is degraded: it can survive {n} more disk failure{}",
                        if n == 1 { "" } else { "s" }
                    ),
                    remedy.clone(),
                ),
            });
        } else if new.redundancy == Some(new.parity) {
            out.push((
                Level::Info,
                "The array is fully protected again".into(),
                String::new(),
            ));
        }
    }

    // Its array may be called something else since: "parity P of Fast".
    let of_any = |name: &str| name.split(" of ").next().map(str::to_owned);
    for o in &old.members {
        // Only a disk taken out leaves the array: on a small one that may
        // begin and end between two looks.
        if !new
            .members
            .iter()
            .any(|m| of_any(&m.name) == of_any(&o.name))
        {
            out.push((
                Level::Info,
                format!("{} was taken out of the array", capitalised(&o.name)),
                if new.parity == 0 {
                    "Its place is free for another disk.".into()
                } else if is_missing(&o.state) {
                    "Parity no longer counts on it: the array is whole again without it.".into()
                } else {
                    "Parity no longer counts on it. It can be pulled out, or used for something \
                     else (Storage › Unassigned Disks)."
                        .into()
                },
            ));
        }
    }

    for m in &new.members {
        let Some(o) = (old.members.iter()).find(|o| of_any(&o.name) == of_any(&m.name)) else {
            continue;
        };
        let name = capitalised(&m.name);
        if m.state != o.state {
            if is_missing(&m.state) && !is_missing(&o.state) {
                let body = match (m.name.starts_with("parity"), new.redundancy.is_some()) {
                    (true, true) => {
                        "The array keeps working with less protection until it is replaced or \
                         put back."
                    }
                    (false, true) => {
                        "Its data is emulated from parity until it is replaced or put back."
                    }
                    (true, false) => {
                        "Without it, parity no longer covers the missing data disks. Put it \
                         back if it still works."
                    }
                    (false, false) if new.parity == 0 => {
                        "The array has no parity disk, so its files cannot be read until it \
                         is back. Put it back if it still works."
                    }
                    (false, false) => {
                        "More disks are missing than parity can cover, so its data cannot be \
                         read. Put it back if it still works."
                    }
                };
                let body = match &m.failed {
                    Some(why) => format!("It was taken out of the array: {why}. {body}"),
                    None => body.into(),
                };
                out.push((Level::Alert, format!("{name} is missing"), body));
            } else if m.state == "rebuilding" {
                out.push((
                    Level::Info,
                    format!("{name}: rebuild started"),
                    String::new(),
                ));
            } else if m.state == "active" && is_missing(&o.state) && new.parity == 0 {
                // Back as it was: told where it is taken back.
            } else if m.state == "active" && (o.state == "rebuilding" || is_missing(&o.state)) {
                // From missing too: a short rebuild can start and end between
                // two looks.
                out.push((Level::Info, format!("{name} is rebuilt"), String::new()));
            } else if m.state == "active" && o.state.contains("folding") {
                out.push((
                    Level::Info,
                    if o.state.ends_with("foldingin") {
                        format!("{name} is folded in: its files are protected")
                    } else {
                        format!("{name}: change of parity finished")
                    },
                    String::new(),
                ));
            }
        }
        if m.read_errors > o.read_errors {
            let n = m.read_errors - o.read_errors;
            out.push((
                Level::Warning,
                format!(
                    "{name}: {n} read error{} corrected from parity",
                    if n == 1 { "" } else { "s" }
                ),
                format!(
                    "{} since the array started. Check its health (SMART) and its cable.",
                    m.read_errors
                ),
            ));
        }
        if m.lost > o.lost {
            out.push((
                Level::Alert,
                format!(
                    "{name}: {} could not be rebuilt and {} lost",
                    bytes_text(m.lost - o.lost),
                    if m.lost - o.lost == 1 { "is" } else { "are" }
                ),
                format!(
                    "Another disk could not be read there, and parity could not cover it. The \
                     rebuild went on; files using those bytes read with an error until they are \
                     written again (restore them from a backup). `paritas lost` lists them. \
                     {} lost in all.",
                    bytes_text(m.lost)
                ),
            ));
        }
        if m.write_errors > o.write_errors {
            let n = m.write_errors - o.write_errors;
            out.push((
                Level::Warning,
                format!(
                    "{name}: {n} failed write{} tried again",
                    if n == 1 { "" } else { "s" }
                ),
                format!(
                    "{} since the array started; after {} it is taken out of the array. \
                     Check its cable and connection, and its health (SMART).",
                    m.write_errors,
                    crate::runtime::MAX_WRITE_ERRORS
                ),
            ));
        }
        // Not for a disk out of the array: slow requests that hung are
        // why it was taken out, as its alert says.
        // Nor for one time: a flash stick can be slow for a while, while much
        // is written to it, and be fine. Told of at the second, and then each
        // time there were twice as many.
        let told = |times: u64| times.checked_ilog2().unwrap_or(0);
        if told(m.slow_times) > told(o.slow_times) && !is_missing(&m.state) {
            let n = m.slow_io.0;
            out.push((
                Level::Warning,
                format!("{name} is answering slowly"),
                format!(
                    "{n} request{} took over {} s since the array started, at {} different times \
                     (the slowest {:.0} s). A disk that slows down is often retrying bad sectors, or its \
                     link is failing: check its health (SMART) and its cable.",
                    if n == 1 { "" } else { "s" },
                    crate::runtime::SLOW_IO.as_secs(),
                    m.slow_times,
                    m.slow_io.1 as f64 / 1000.0,
                ),
            ));
        }
    }

    for (device, pct) in &new.usage {
        let before = old
            .usage
            .iter()
            .find(|(d, _)| d == device)
            .map_or(0, |(_, p)| *p);
        if usage_level(*pct, settings) > usage_level(before, settings) {
            let alert = usage_level(*pct, settings) == 2;
            out.push((
                if alert { Level::Alert } else { Level::Warning },
                format!("{} is {pct}% full", capitalised(device)),
                format!(
                    "Free some space, or add a disk. New files go to the other disks once a \
                     share's minimum free space is reached.{}",
                    if new.keeps_deleted {
                        " What is deleted frees none while a snapshot has it: the oldest can \
                         be removed (Shares, Snapshots)."
                    } else {
                        ""
                    }
                ),
            ));
        }
    }
    out
}

/// What is worth telling about a disk's new health reading, after `old`
/// (none before the first). Told: a worse judgement, and, while it is not
/// OK, a count of bad sectors or errors going up; a disk OK again. Not
/// told: temperature moving within the same judgement.
pub fn health_change(
    member: &str,
    old: Option<&crate::health::DiskHealth>,
    new: &crate::health::DiskHealth,
) -> Option<Change> {
    use crate::health::HealthState;
    if matches!(new.state, HealthState::Standby | HealthState::Unavailable) {
        return None;
    }
    let before = old
        .map(|o| o.state)
        .filter(|s| !matches!(s, HealthState::Standby | HealthState::Unavailable))
        .unwrap_or(HealthState::Ok);
    let counts = |h: &crate::health::DiskHealth| {
        [
            h.reallocated,
            h.pending,
            h.uncorrectable,
            h.crc_errors,
            h.media_errors,
        ]
    };
    let grew = old.is_some_and(|o| {
        counts(new)
            .iter()
            .zip(counts(o))
            .any(|(n, o)| n.unwrap_or(0) > o.unwrap_or(0))
    });
    let name = capitalised(member);
    if new.state >= HealthState::Warning && (new.state > before || grew) {
        let failing = new.state == HealthState::Failing;
        Some((
            if failing {
                Level::Alert
            } else {
                Level::Warning
            },
            format!(
                "{name} health: {}",
                if failing { "failing" } else { "warning" }
            ),
            new.problems.join("; "),
        ))
    } else if new.state == HealthState::Ok && before >= HealthState::Warning {
        Some((
            Level::Info,
            format!("{name} health is OK again"),
            String::new(),
        ))
    } else {
        None
    }
}

/// Keeps the usage that was last told about, so that a disk hovering at a
/// limit is not told about again and again: it must fall 2 points below
/// the limit first.
pub fn settle_usage(old: Option<&Snapshot>, new: &mut Snapshot, settings: &Settings) {
    let Some(old) = old else { return };
    for (device, pct) in &mut new.usage {
        if let Some((_, before)) = old.usage.iter().find(|(d, _)| d == device) {
            let (lb, ln) = (usage_level(*before, settings), usage_level(*pct, settings));
            if ln < lb {
                let limit = if lb == 2 {
                    settings.usage_alert
                } else {
                    settings.usage_warning
                };
                if pct.saturating_add(2) > limit {
                    *pct = *before;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::HealthState;

    fn member(name: &str, state: &str) -> MemberSnap {
        MemberSnap {
            name: name.into(),
            state: state.into(),
            read_errors: 0,
            write_errors: 0,
            slow_io: (0, 0),
            slow_times: 0,
            lost: 0,
            failed: None,
        }
    }

    fn snap() -> Snapshot {
        Snapshot {
            members: vec![
                member("parity P", "active"),
                member("disk 1", "active"),
                member("disk 2", "active"),
            ],
            redundancy: Some(1),
            parity: 1,
            usage: vec![("disk 1".into(), 50), ("disk 2".into(), 10)],
            keeps_deleted: false,
        }
    }

    fn subjects(c: &[Change]) -> Vec<String> {
        c.iter()
            .map(|(l, s, _)| format!("{}: {s}", l.name()))
            .collect()
    }

    #[test]
    fn healthy_start_says_nothing() {
        assert!(changes(None, &snap(), &Settings::default()).is_empty());
        assert!(changes(Some(&snap()), &snap(), &Settings::default()).is_empty());
    }

    #[test]
    fn degraded_start_is_told() {
        let mut s = snap();
        s.members[2].state = "missing".into();
        s.redundancy = Some(0);
        assert_eq!(
            subjects(&changes(None, &s, &Settings::default())),
            [
                "alert: The array is unprotected",
                "alert: Disk 2 is missing"
            ]
        );
    }

    #[test]
    fn a_failed_disk_says_why() {
        let mut s = snap();
        s.members[2].state = "missing".into();
        s.members[2].failed = Some("/dev/sdc stopped answering".into());
        s.redundancy = Some(0);
        let c = changes(Some(&snap()), &s, &Settings::default());
        let (_, _, body) = c.iter().find(|(_, s, _)| s == "Disk 2 is missing").unwrap();
        assert!(
            body.starts_with("It was taken out of the array: /dev/sdc stopped answering. "),
            "{body}"
        );
        // Its slow requests are not told on their own, then or later.
        let mut later = s.clone();
        later.members[2].slow_io = (3, 60_000);
        later.members[2].slow_times = 2;
        for c in [
            changes(Some(&snap()), &later, &Settings::default()),
            changes(Some(&s), &later, &Settings::default()),
        ] {
            assert!(!subjects(&c).iter().any(|s| s.contains("slowly")));
        }
    }

    /// Its array was given another name: nothing was taken out.
    #[test]
    fn an_array_renamed() {
        let called = |name: &str, state: &str| {
            let mut s = snap();
            s.members
                .push(member(&format!("parity P of {name}"), state));
            s
        };
        let c = |to: &Snapshot| {
            let before = called("Array 2", "active");
            subjects(&changes(Some(&before), to, &Settings::default()))
        };
        assert!(c(&called("Fast", "active")).is_empty());
        let failed = c(&called("Fast", "missing"));
        assert!(
            failed.iter().any(|s| s.contains("arity P of Fast")),
            "{failed:?}"
        );
    }

    #[test]
    fn a_disk_taken_out() {
        for (state, more) in [
            ("foldingout", "It can be pulled out"),
            ("missingfoldingout", "whole again"),
            ("active", "It can be pulled out"),
            ("missing", "whole again"),
        ] {
            let mut before = snap();
            before.members.push(member("disk 3", state));
            let done = snap();
            let c = changes(Some(&before), &done, &Settings::default());
            assert_eq!(subjects(&c), ["info: Disk 3 was taken out of the array"]);
            assert!(c[0].2.contains(more), "{}", c[0].2);
        }
    }

    #[test]
    fn fold_in_finished() {
        let mut folding = snap();
        folding.members.push(member("disk 3", "foldingin"));
        let mut done = folding.clone();
        done.members[3].state = "active".into();
        assert_eq!(
            subjects(&changes(Some(&folding), &done, &Settings::default())),
            ["info: Disk 3 is folded in: its files are protected"]
        );
        folding.members[3].state = "foldingout".into();
        assert_eq!(
            subjects(&changes(Some(&folding), &done, &Settings::default())),
            ["info: Disk 3: change of parity finished"]
        );
    }

    /// A new array computing its parity: nothing is missing, so the advice
    /// is to wait for the rebuild, not to replace a disk.
    #[test]
    fn new_array_computing_parity() {
        let mut s = snap();
        s.members[0].state = "rebuilding".into();
        s.redundancy = Some(0);
        let c = changes(None, &s, &Settings::default());
        assert_eq!(subjects(&c)[0], "alert: The array is unprotected");
        assert_eq!(
            c[0].2,
            "Another disk failure loses data. Parity P is being rebuilt: protection returns \
             when that is done."
        );
        s.members[2].state = "missing".into();
        let c = changes(None, &s, &Settings::default());
        assert!(c[0].2.ends_with("Replace or put back the missing disk."));
    }

    /// Nothing is said of parity, or of protection, where there is none.
    #[test]
    fn a_disk_comes_and_goes_without_parity() {
        let settings = Settings::default();
        let mut alone = snap();
        alone.members.retain(|m| !m.name.starts_with("parity"));
        (alone.parity, alone.redundancy) = (0, Some(0));
        assert!(changes(None, &alone, &settings).is_empty());
        let mut short = alone.clone();
        short.members[1].state = "missing".into();
        short.redundancy = None;
        let c = changes(Some(&alone), &short, &settings);
        assert_eq!(subjects(&c), ["alert: Disk 2 is missing"]);
        assert!(c[0].2.starts_with("The array has no parity disk"), "{c:?}");
        assert!(changes(Some(&short), &alone, &settings).is_empty());
        let mut less = alone.clone();
        less.members.pop();
        let c = changes(Some(&short), &less, &settings);
        assert_eq!(subjects(&c), ["info: Disk 2 was taken out of the array"]);
        assert!(!c[0].2.contains("Parity"), "{c:?}");
    }

    #[test]
    fn rebuild_and_recovery() {
        let settings = Settings::default();
        let mut missing = snap();
        missing.members[2].state = "missing".into();
        missing.redundancy = Some(0);
        let mut rebuilding = missing.clone();
        rebuilding.members[2].state = "rebuilding".into();
        assert_eq!(
            subjects(&changes(Some(&missing), &rebuilding, &settings)),
            ["info: Disk 2: rebuild started"]
        );
        let done = snap();
        assert_eq!(
            subjects(&changes(Some(&rebuilding), &done, &settings)),
            [
                "info: The array is fully protected again",
                "info: Disk 2 is rebuilt"
            ]
        );
        assert_eq!(
            subjects(&changes(Some(&missing), &done, &settings)),
            [
                "info: The array is fully protected again",
                "info: Disk 2 is rebuilt"
            ]
        );
    }

    #[test]
    fn errors_and_space() {
        let settings = Settings::default();
        let old = snap();
        let mut new = snap();
        new.members[1].read_errors = 3;
        new.members[1].write_errors = 1;
        new.members[2].slow_io = (2, 14_000);
        new.members[2].slow_times = 2;
        new.members[2].lost = 512;
        new.usage[0].1 = 91;
        let c = changes(Some(&old), &new, &settings);
        assert_eq!(
            subjects(&c),
            [
                "warning: Disk 1: 3 read errors corrected from parity",
                "warning: Disk 1: 1 failed write tried again",
                "alert: Disk 2: 512 bytes could not be rebuilt and are lost",
                "warning: Disk 2 is answering slowly",
                "warning: Disk 1 is 91% full",
            ]
        );
        // Slow at one time is nothing to tell; the third is no news.
        let mut slow = snap();
        slow.members[2].slow_io = (9, 14_000);
        slow.members[2].slow_times = 1;
        assert!(changes(Some(&old), &slow, &settings).is_empty());
        let mut third = new.clone();
        third.members[2].slow_times = 3;
        assert!(changes(Some(&new), &third, &settings).is_empty());
        // The same again: nothing new.
        assert!(changes(Some(&new), &new.clone(), &settings).is_empty());
        // Fuller: told again.
        let mut worse = new.clone();
        worse.usage[0].1 = 99;
        assert_eq!(
            subjects(&changes(Some(&new), &worse, &settings)),
            ["alert: Disk 1 is 99% full"]
        );
        assert!(
            !changes(Some(&new), &worse, &settings)[0]
                .2
                .contains("snapshot")
        );
        worse.keeps_deleted = true;
        assert!(
            changes(Some(&new), &worse, &settings)[0]
                .2
                .contains("snapshot")
        );
    }

    #[test]
    fn health_changes() {
        use crate::health::DiskHealth;
        let tell = |old: Option<&DiskHealth>, new: &DiskHealth| {
            health_change("disk 2", old, new).map(|(l, s, b)| format!("{}: {s}: {b}", l.name()))
        };
        let ok = DiskHealth {
            state: HealthState::Ok,
            temperature: Some(34),
            pending: Some(0),
            ..DiskHealth::default()
        };
        assert_eq!(tell(None, &ok), None);
        let mut warm = ok.clone();
        warm.state = HealthState::Warning;
        warm.temperature = Some(46);
        warm.problems = vec!["46 °C: warm (warning at 45 °C)".into()];
        assert_eq!(
            tell(Some(&ok), &warm).as_deref(),
            Some("warning: Disk 2 health: warning: 46 °C: warm (warning at 45 °C)")
        );
        // Warmer still, same judgement: not told.
        let mut warmer = warm.clone();
        warmer.temperature = Some(47);
        warmer.problems = vec!["47 °C: warm (warning at 45 °C)".into()];
        assert_eq!(tell(Some(&warm), &warmer), None);
        // A sector pending: told, though the judgement is the same.
        let mut pending = warmer.clone();
        pending.pending = Some(1);
        assert!(
            tell(Some(&warmer), &pending)
                .unwrap()
                .starts_with("warning: Disk 2 health")
        );
        // Spun down, then read again: nothing.
        let mut standby = pending.clone();
        standby.state = HealthState::Standby;
        assert_eq!(tell(Some(&pending), &standby), None);
        let mut failing = pending.clone();
        failing.state = HealthState::Failing;
        assert!(
            tell(Some(&standby), &failing)
                .unwrap()
                .starts_with("alert: Disk 2 health: failing")
        );
        assert_eq!(
            tell(Some(&failing), &ok).as_deref(),
            Some("info: Disk 2 health is OK again: ")
        );
        // A disk found failing at the first reading.
        assert!(tell(None, &failing).is_some());
    }

    #[test]
    fn usage_hovering_at_a_limit_is_told_once() {
        let settings = Settings::default();
        let mut last = snap();
        last.usage[0].1 = 90;
        let mut told = 0;
        for pct in [89, 90, 89, 90, 89, 87, 90] {
            let mut new = snap();
            new.usage[0].1 = pct;
            settle_usage(Some(&last), &mut new, &settings);
            told += changes(Some(&last), &new, &settings).len();
            last = new;
        }
        // Only after falling to 87 (2 below the limit) and rising again.
        assert_eq!(told, 1);
    }

    #[test]
    fn secrets_are_hidden_and_kept() {
        let saved = Settings {
            email: Some(Email {
                server: "smtp.example.com".into(),
                username: "nas".into(),
                password: "hunter22".into(),
                from: "nas@example.com".into(),
                to: vec!["me@example.com".into()],
                ..Email::default()
            }),
            push: vec![
                Push {
                    id: 1,
                    service: Service::Gotify {
                        url: "https://gotify.example.com".into(),
                        token: "Atoken".into(),
                    },
                    level: Level::Warning,
                },
                Push {
                    id: 2,
                    service: Service::Ntfy {
                        url: "https://ntfy.sh/topic".into(),
                        token: String::new(),
                    },
                    level: Level::Info,
                },
            ],
            ..Settings::default()
        };
        saved.check().unwrap();
        let shown = saved.redacted();
        let text = serde_json::to_string(&shown).unwrap();
        assert!(
            !text.contains("hunter22") && !text.contains("Atoken"),
            "{text}"
        );
        assert!(text.contains(r#""service":"gotify""#), "{text}");
        // Sent back as shown: the same settings.
        assert_eq!(shown.clone().with_secrets_of(&saved).unwrap(), saved);
        // The first destination removed and a new one added: the gotify
        // token follows its id; the new one is numbered.
        let mut edited = shown.clone();
        edited.push.remove(1);
        edited.push.push(Push {
            id: 0,
            service: Service::Slack {
                url: "https://hooks.slack.com/services/x".into(),
            },
            level: Level::Alert,
        });
        let merged = edited.with_secrets_of(&saved).unwrap();
        assert_eq!(merged.push[0], saved.push[0]);
        assert_eq!(merged.push[1].id, 3);
        // A kept secret with nothing to keep.
        let mut bad = shown;
        bad.push[0].id = 9;
        assert!(
            bad.with_secrets_of(&saved)
                .unwrap_err()
                .contains("gotify: give its token again")
        );
    }

    #[test]
    fn checks() {
        let ok = |s: &Settings| s.check();
        let mut s = Settings::default();
        assert!(ok(&s).is_ok());
        s.push.push(Push {
            id: 1,
            service: Service::Ntfy {
                url: "https://ntfy.sh/".into(),
                token: String::new(),
            },
            level: Level::Info,
        });
        assert!(ok(&s).unwrap_err().contains("topic"));
        s.push[0].service = Service::Webhook {
            url: "ftp://x".into(),
        };
        assert!(ok(&s).unwrap_err().contains("https://"));
        s.push[0].service = Service::Pushover {
            user: String::new(),
            token: "t".into(),
        };
        assert_eq!(ok(&s).unwrap_err(), "pushover: give its user key");
        s.push.clear();
        s.email = Some(Email {
            server: "smtp.example.com".into(),
            from: "not an address".into(),
            to: vec!["me@example.com".into()],
            ..Email::default()
        });
        assert!(ok(&s).unwrap_err().contains("not an email address"));
        s.email.as_mut().unwrap().from = "Paritas <nas@example.com>".into();
        assert!(ok(&s).is_ok());
        s.usage_warning = 99;
        assert!(ok(&s).unwrap_err().contains("below"));
    }

    #[test]
    fn to_a_syslog_server() {
        let n = Notification {
            id: 1,
            time: 1_797_084_309,
            level: Level::Warning,
            subject: "Disk 2 is hot".into(),
            body: "It has 52 \u{b0}C.\nLook at its fan.".into(),
            read: false,
            unsent: Vec::new(),
            later: None,
        };
        let mut to = Syslog {
            server: "127.0.0.1".into(),
            facility: "local3".into(),
            ..Syslog::default()
        };
        let said = "<156>1 2026-12-12T14:05:09Z tower paritas - warning - \u{feff}Disk 2 is hot: \
                    It has 52 \u{b0}C. Look at its fan.";
        assert_eq!(syslog_message(&to, "tower", &n), said);
        let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let wait = Some(std::time::Duration::from_secs(5));
        server.set_read_timeout(wait).unwrap();
        to.port = Some(server.local_addr().unwrap().port());
        send_syslog(&to, "tower", &n).unwrap();
        let mut buf = [0; 4096];
        let got = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..got], said.as_bytes());

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        to.transport = Transport::Tcp;
        to.port = Some(server.local_addr().unwrap().port());
        let settings = Settings {
            syslog: Some(to),
            ..Settings::default()
        };
        settings.check().unwrap();
        let sent = deliver(&settings, "tower", &n, false);
        assert_eq!(
            (sent[0].destination.as_str(), &sent[0].error),
            ("syslog", &None)
        );
        let mut text = String::new();
        let mut from = server.accept().unwrap().0;
        std::io::Read::read_to_string(&mut from, &mut text).unwrap();
        assert_eq!(text, format!("{} {said}", said.len()));
        // Nobody there: said, and tried again later as any other.
        drop(server);
        assert!(deliver(&settings, "tower", &n, false)[0].error.is_some());

        for (server, facility) in [("", "daemon"), ("a b", "daemon"), ("nas", "kern")] {
            let syslog = Syslog {
                server: server.into(),
                facility: facility.into(),
                ..Syslog::default()
            };
            let settings = Settings {
                syslog: Some(syslog),
                ..Settings::default()
            };
            assert!(settings.check().is_err(), "{server} {facility}");
        }
    }

    #[test]
    fn history_is_kept_and_capped() {
        let dir = std::env::temp_dir().join(format!("paritas-notify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let history = dir.join("history.json");
        let n = Notifier::new(dir.join("missing-settings.json"), history.clone());
        // Settings that send nowhere: notify() queues, the sender finds no
        // destination.
        for i in 0..(HISTORY_LEN + 5) {
            n.notify(Level::Info, format!("n{i}"), "");
        }
        let list = n.list();
        assert_eq!(list.notifications.len(), HISTORY_LEN);
        assert_eq!(
            list.notifications[0].subject,
            format!("n{}", HISTORY_LEN + 4)
        );
        assert_eq!(list.unread, HISTORY_LEN);
        let first = list.notifications[0].id;
        assert_eq!(n.mark_read(Some(&[first])), 1);
        let again = Notifier::new(dir.join("missing-settings.json"), history);
        assert_eq!(again.list().unread, HISTORY_LEN - 1);
        again.notify(Level::Alert, "next", "");
        assert_eq!(again.list().notifications[0].id, first + 1);
        assert_eq!(again.clear(), HISTORY_LEN);
        assert_eq!(again.list().notifications.len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Answers one HTTP request on `listener` with 200; gives its body.
    #[test]
    fn an_authority_of_ones_own() {
        let with = |pem: &str| Settings {
            authority: Some(pem.into()),
            ..Settings::default()
        };
        let cert = crate::certificate::tests::CERT;
        assert_eq!(with(cert).check(), Ok(()));
        assert_eq!(authority_certificates(&format!("{cert}\n{cert}")).len(), 2);
        assert!(
            with("-----BEGIN CERTIFICATE-----\n!\n-----END CERTIFICATE-----")
                .check()
                .is_err()
        );
        assert!(with("").check().is_err());
        let key = format!("{cert}\n-----BEGIN {} KEY-----", "PRIVATE");
        assert!(with(&key).check().unwrap_err().contains("private key"));
    }

    /// With a server whose certificate `PARITAS_AUTHORITY` (a PEM file)
    /// signed, at `PARITAS_WEBHOOK`: `cargo test own_authority -- --ignored`.
    #[test]
    #[ignore]
    fn sent_with_an_own_authority() {
        let url = std::env::var("PARITAS_WEBHOOK").unwrap();
        let pem = std::fs::read_to_string(std::env::var("PARITAS_AUTHORITY").unwrap()).unwrap();
        let n = Notification {
            id: 1,
            time: 0,
            level: Level::Info,
            subject: "x".into(),
            body: String::new(),
            read: false,
            unsent: Vec::new(),
            later: None,
        };
        let to = Service::Webhook { url };
        let e = send_push(&to, "h", &n, None).unwrap_err();
        assert!(e.contains("not trusted"), "{e}");
        assert_eq!(send_push(&to, "h", &n, Some(&pem)), Ok(()));
        let other = crate::certificate::tests::CERT;
        assert!(send_push(&to, "h", &n, Some(other)).is_err());
    }

    /// The same for mail, with a server at `PARITAS_MAIL` (`localhost:PORT`):
    /// ParitasOS has one, `os/test/mail.py`. `PARITAS_STARTTLS` for its other
    /// port.
    #[test]
    #[ignore]
    fn mailed_with_an_own_authority() {
        let at = std::env::var("PARITAS_MAIL").unwrap();
        let (server, port) = at.split_once(':').unwrap();
        let pem = std::fs::read_to_string(std::env::var("PARITAS_AUTHORITY").unwrap()).unwrap();
        let e = Email {
            server: server.into(),
            port: Some(port.parse().unwrap()),
            security: match std::env::var_os("PARITAS_STARTTLS") {
                Some(_) => Security::Starttls,
                None => Security::Tls,
            },
            username: String::new(),
            password: String::new(),
            from: "nas@example.com".into(),
            to: vec!["me@example.com".into()],
            level: Level::Info,
        };
        let n = Notification {
            id: 1,
            time: 0,
            level: Level::Info,
            subject: "x".into(),
            body: String::new(),
            read: false,
            unsent: Vec::new(),
            later: None,
        };
        let refused = send_email(&e, "h", &n, None).unwrap_err();
        assert!(refused.contains("not trusted"), "{refused}");
        assert_eq!(send_email(&e, "h", &n, Some(&pem)), Ok(()));
        let other = crate::certificate::tests::CERT;
        let refused = send_email(&e, "h", &n, Some(other)).unwrap_err();
        assert!(refused.contains("not trusted"), "{refused}");
    }

    fn catch_one(listener: std::net::TcpListener) -> std::thread::JoinHandle<String> {
        use std::io::{Read, Write};
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if got.len() >= end + 4 + len {
                        stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .unwrap();
                        return text[end + 4..].to_string();
                    }
                }
                if n == 0 {
                    return String::new();
                }
            }
        })
    }

    #[test]
    fn failed_sends_are_tried_again() {
        let dir = std::env::temp_dir().join(format!("paritas-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let catcher = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = catcher.local_addr().unwrap().port();
        drop(catcher); // nothing listens: sending fails
        let service = Service::Webhook {
            url: format!("http://127.0.0.1:{port}/hook"),
        };
        let label = service.label();
        let settings = Settings {
            push: vec![Push {
                id: 1,
                service,
                level: Level::Info,
            }],
            ..Settings::default()
        };
        let (file, history) = (dir.join("notify.json"), dir.join("history.json"));
        std::fs::create_dir_all(&dir).unwrap();
        settings.save(&file).unwrap();
        // A command that ends right after: what fails is kept to send.
        let n = Notifier::new(file.clone(), history.clone());
        assert!(
            n.notify_now(Level::Warning, "first", "a")[0]
                .error
                .is_some()
        );
        assert!(n.notify_now(Level::Alert, "second", "")[0].error.is_some());
        // The server, later, has both to send, and waits for the
        // destination's turn.
        let n = Notifier::new(file, history);
        let unsent = |n: &Notifier| {
            n.list()
                .notifications
                .iter()
                .filter(|x| x.unsent.contains(&label))
                .count()
        };
        assert_eq!(unsent(&n), 2);
        assert!(n.next_retry_in() > Duration::from_secs(1));
        // Back: the two go as one summary, and are no longer waiting.
        let got = catch_one(std::net::TcpListener::bind(("127.0.0.1", port)).unwrap());
        for r in n.state.lock().unwrap().retry.values_mut() {
            r.at = 0;
        }
        n.retry_due();
        let body = got.join().unwrap();
        assert!(
            body.contains("2 notifications could not be sent earlier"),
            "{body}"
        );
        assert!(body.contains("first") && body.contains("second"), "{body}");
        assert!(body.contains("\"level\":\"alert\""), "{body}");
        assert_eq!(unsent(&n), 0);
        assert!(n.state.lock().unwrap().retry.is_empty());
        assert_eq!(n.info().unwrap().deliveries[0].waiting, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_waits_is_sent_together() {
        let dir = std::env::temp_dir().join(format!("paritas-later-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let service = Service::Webhook {
            url: format!("http://{}/hook", listener.local_addr().unwrap()),
        };
        // An hour from now, whatever the time is.
        let in_an_hour = (crate::quiet::time_of_day() / 60 + 60) % 1440;
        let time = format!("{:02}:{:02}", in_an_hour / 60, in_an_hour % 60);
        let mut settings = Settings {
            push: vec![Push {
                id: 1,
                service,
                level: Level::Info,
            }],
            digest: Some(time),
            ..Settings::default()
        };
        let (file, history) = (dir.join("notify.json"), dir.join("history.json"));
        settings.save(&file).unwrap();
        let n = Notifier::new(file.clone(), history.clone());
        for subject in ["first", "second"] {
            let made = n.keep(Level::Info, subject.into(), String::new());
            n.send_new(&made);
        }
        n.send_waiting();
        let waiting = |n: &Notifier| {
            let list = n.list().notifications;
            list.iter().filter(|x| x.later.is_some()).count()
        };
        assert_eq!(waiting(&n), 2, "not before their time");
        assert!(n.next_retry_in() > Duration::from_secs(3000));
        // They still wait after a restart, and go once they need not.
        let n = Notifier::new(file.clone(), history);
        assert_eq!(waiting(&n), 2);
        settings.digest = None;
        settings.save(&file).unwrap();
        let got = catch_one(listener);
        n.send_waiting();
        let body = got.join().unwrap();
        assert!(body.contains("\"subject\":\"2 notifications\""), "{body}");
        assert!(body.contains("first") && body.contains("second"), "{body}");
        assert_eq!(waiting(&n), 0);
        assert!(n.list().notifications.iter().all(|x| x.unsent.is_empty()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_missed_is_sent_late() {
        let n = Notification {
            id: 4,
            time: 0,
            level: Level::Warning,
            subject: "Disk 2 is answering slowly".into(),
            body: "Check it.".into(),
            read: false,
            unsent: vec!["email".into()],
            later: None,
        };
        let late = catch_up_message(&[&n]);
        assert_eq!(late.subject, n.subject);
        assert!(
            late.body
                .starts_with("Check it.\n\n(Sent late: made 1970-01-01")
        );
        assert!(late.unsent.is_empty());
    }

    #[test]
    fn a_restart_does_not_tell_again() {
        let dir = std::env::temp_dir().join(format!("paritas-told-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = Settings::default();
        let mut degraded = snap();
        degraded.members[1].state = "missing".into();
        degraded.members[1].read_errors = 7;
        degraded.redundancy = Some(0);
        let n = Notifier::new(dir.join("notify.json"), dir.join("history.json"));
        assert_eq!(n.last_told("a1"), None);
        assert!(!changes(None, &degraded, &settings).is_empty());
        n.told("a1", &degraded, &settings);
        // A new server: nothing new to tell of the same array.
        let n = Notifier::new(dir.join("notify.json"), dir.join("history.json"));
        let kept = n.last_told("a1").unwrap();
        assert_eq!(kept.members[1].read_errors, 0);
        let mut again = degraded.clone();
        again.members[1].read_errors = 0;
        assert_eq!(
            subjects(&changes(Some(&kept), &again, &settings)),
            Vec::<String>::new()
        );
        // But what changed since is told; and another array is new.
        let mut worse = again.clone();
        worse.members[0].read_errors = 2;
        assert_eq!(changes(Some(&kept), &worse, &settings).len(), 1);
        assert_eq!(n.last_told("other"), None);
        // Kept seldom: counts alone do not write it again.
        let path = dir.join("notified-state.json");
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        n.told("a1", &worse, &settings);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
        // Another array's is kept beside it.
        n.told("b2", &snap(), &settings);
        let n = Notifier::new(dir.join("notify.json"), dir.join("history.json"));
        assert_eq!(n.last_told("b2").unwrap().redundancy, snap().redundancy);
        assert_eq!(n.last_told("a1").unwrap().redundancy, Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn times_and_text() {
        assert_eq!(format_time(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_time(1_797_084_300), "2026-12-12 14:05 UTC");
        let n = Notification {
            id: 1,
            time: 0,
            level: Level::Warning,
            subject: "s".into(),
            body: "b".into(),
            read: false,
            unsent: Vec::new(),
            later: None,
        };
        assert_eq!(
            message_text("tower", &n),
            "b\n\ntower · warning · 1970-01-01 00:00 UTC"
        );
    }
}
