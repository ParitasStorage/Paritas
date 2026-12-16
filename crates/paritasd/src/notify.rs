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

/// Where notifications go, and when disks count as full.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Sending email, if set up.
    #[serde(default)]
    pub email: Option<Email>,
    /// Push destinations.
    #[serde(default)]
    pub push: Vec<Push>,
    /// A disk this full (percent) is a warning; 0 never.
    #[serde(default = "default_usage_warning")]
    pub usage_warning: u8,
    /// A disk this full (percent) is an alert; 0 never.
    #[serde(default = "default_usage_alert")]
    pub usage_alert: u8,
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
            usage_warning: default_usage_warning(),
            usage_alert: default_usage_alert(),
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
        Ok(())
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

    /// Reads the settings at `path`; the defaults if there are none.
    pub fn load(path: &Path) -> Result<Settings, String> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
            }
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

/// Writes `bytes` to `path` through a temporary file, readable by its owner
/// only.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let tmp = path.with_extension("new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    {
        let mut file = options.open(&tmp).map_err(fail)?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(fail)?;
    }
    std::fs::rename(&tmp, path).map_err(fail)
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    /// The destination, as shown (`email`, `ntfy (ntfy.sh/topic)`, …).
    pub destination: String,
    /// When, in seconds since 1970.
    pub time: u64,
    /// Why it failed; `None` if it was sent.
    pub error: Option<String>,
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

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(SEND_TIMEOUT))
        .user_agent("Paritas")
        .build()
        .into()
}

fn http_error(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(401 | 403) => "refused: check the token or key".into(),
        ureq::Error::StatusCode(404) => "not found: check the address".into(),
        ureq::Error::StatusCode(code) => format!("the service answered {code}"),
        // Not the full error: it can hold the address, and some addresses
        // hold secrets.
        ureq::Error::Timeout(_) => "no answer in time".into(),
        ureq::Error::HostNotFound => "the service's address was not found (DNS)".into(),
        ureq::Error::ConnectionFailed => "cannot connect to the service".into(),
        ureq::Error::Io(e) => format!("network error: {}", e.kind()),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => {
            "TLS failed: the service's certificate is not trusted".into()
        }
        other => format!("{other}"),
    }
}

fn post_json(url: &str, headers: &[(&str, &str)], body: serde_json::Value) -> Result<(), String> {
    let mut req = agent().post(url).header("Content-Type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    req.send(body.to_string()).map(|_| ()).map_err(http_error)
}

/// Sends `n` to a push destination.
pub fn send_push(service: &Service, host: &str, n: &Notification) -> Result<(), String> {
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
            )
        }
        Service::Gotify { url, token } => post_json(
            &format!("{}/message", url.trim_end_matches('/')),
            &[("X-Gotify-Key", token)],
            serde_json::json!({
                "title": title, "message": text,
                "priority": match n.level { Level::Info => 2, Level::Warning => 5, Level::Alert => 8 },
            }),
        ),
        Service::Pushover { user, token } => agent()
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
            )
        }
        Service::Slack { url } => post_json(
            url,
            &[],
            serde_json::json!({ "text": format!("*{title}*\n{text}") }),
        ),
        Service::Webhook { url } => post_json(
            url,
            &[],
            serde_json::json!({
                "host": host, "id": n.id, "time": n.time, "level": n.level,
                "subject": n.subject, "body": n.body,
            }),
        ),
    }
}

/// Sends `n` by email.
pub fn send_email(e: &Email, host: &str, n: &Notification) -> Result<(), String> {
    use lettre::message::{Mailbox, header::ContentType};
    use lettre::transport::smtp::authentication::Credentials;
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
    if !e.username.is_empty() {
        transport = transport.credentials(Credentials::new(e.username.clone(), e.password.clone()));
    }
    transport.build().send(&message).map(|_| ()).map_err(|err| {
        let text = err.to_string();
        if err.is_permanent() && text.contains("535") {
            "the mail server refused the user name or password".into()
        } else {
            format!("the mail server: {text}")
        }
    })
}

/// Sends `n` to each destination in `settings` that takes its level (all
/// of them if `every`). Returns how each went.
pub fn deliver(settings: &Settings, host: &str, n: &Notification, every: bool) -> Vec<Delivery> {
    // Each destination in its own thread: a slow one does not hold up the
    // others.
    std::thread::scope(|s| {
        let mut sends = Vec::new();
        if let Some(e) = settings
            .email
            .as_ref()
            .filter(|e| every || n.level >= e.level)
        {
            sends.push(("email".to_owned(), s.spawn(move || send_email(e, host, n))));
        }
        for p in settings.push.iter().filter(|p| every || n.level >= p.level) {
            sends.push((
                p.service.label(),
                s.spawn(move || send_push(&p.service, host, n)),
            ));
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
            })
            .collect()
    })
}

/// Keeps the history and sends notifications, in the background.
pub struct Notifier {
    settings_path: Option<PathBuf>,
    history_path: Option<PathBuf>,
    state: Mutex<State>,
    queue: Mutex<Option<mpsc::Sender<Notification>>>,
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
}

impl Notifier {
    /// A notifier keeping its settings at `settings` and its history at
    /// `history`, read now.
    pub fn new(settings: PathBuf, history: PathBuf) -> Arc<Notifier> {
        let list: Vec<Notification> = std::fs::read(&history)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let next_id = list.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        Arc::new(Notifier {
            settings_path: Some(settings),
            history_path: Some(history),
            state: Mutex::new(State {
                history: list,
                next_id,
                deliveries: BTreeMap::new(),
            }),
            queue: Mutex::new(None),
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
            self.send_later(n);
        }
    }

    /// Makes a notification and sends it at once, waiting: for a process
    /// that ends right after. Says how sending went.
    pub fn notify_now(&self, level: Level, subject: &str, body: &str) -> Vec<Delivery> {
        let n = self.keep(level, subject.into(), body.into());
        let results = match self.settings() {
            Ok(settings) => deliver(&settings, &host_name(), &n, false),
            Err(e) => vec![Delivery {
                destination: "settings".into(),
                time: now(),
                error: Some(e),
            }],
        };
        self.record(&results);
        results
    }

    /// Adds a notification to the history, and to the log.
    fn keep(&self, level: Level, subject: String, body: String) -> Notification {
        let mut state = self.state.lock().unwrap();
        let n = Notification {
            id: state.next_id,
            time: now(),
            level,
            subject,
            body,
            read: false,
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

    fn send_later(self: &Arc<Self>, n: Notification) {
        let mut queue = self.queue.lock().unwrap();
        if queue.is_none() {
            let (tx, rx) = mpsc::channel::<Notification>();
            let me = Arc::downgrade(self);
            let spawned = std::thread::Builder::new()
                .name("notify".into())
                .spawn(move || {
                    while let Ok(n) = rx.recv() {
                        let Some(me) = me.upgrade() else { break };
                        me.send_now(&n);
                    }
                });
            if spawned.is_err() {
                eprintln!("paritasd: cannot start sending notifications");
                return;
            }
            *queue = Some(tx);
        }
        let _ = queue.as_ref().unwrap().send(n);
    }

    fn send_now(&self, n: &Notification) {
        let settings = match self.settings() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("paritasd: notifications not sent: {e}");
                return;
            }
        };
        let results = deliver(&settings, &host_name(), n, false);
        self.record(&results);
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
        Ok(NotifyInfo {
            settings,
            deliveries: state.deliveries.values().cloned().collect(),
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
        let labels: Vec<String> = new
            .email
            .iter()
            .map(|_| "email".to_owned())
            .chain(new.push.iter().map(|p| p.service.label()))
            .collect();
        self.state
            .lock()
            .unwrap()
            .deliveries
            .retain(|k, _| labels.contains(k));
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
        };
        let results = deliver(&settings, &host, &n, true);
        if results.is_empty() {
            return Err("nowhere to send to: set up email or a push service first".into());
        }
        self.record(&results);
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// Bytes lost (could not be rebuilt).
    pub lost: u64,
    /// Why it was taken out of the array, if it failed since start.
    pub failed: Option<String>,
}

/// The array, as far as notifications care.
#[derive(Clone, Debug, PartialEq, Eq)]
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
        }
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
                    lost: 0,
                    failed: None,
                })
                .collect(),
            redundancy: Some(self.parity),
            parity: self.parity,
            usage: Vec::new(),
        }
    }
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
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
            "Parity disagreed with the data in {} byte(s) ({took}): {}. {done}{skipped}",
            f.mismatched,
            whose.join(", ")
        ),
    )
}

/// "1.5 GiB", "64.0 MiB", "512 B".
fn human_bytes(bytes: u64) -> String {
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
        if worse {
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

    for m in &new.members {
        let Some(o) = old.members.iter().find(|o| o.name == m.name) else {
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
        if m.slow_io.0 > o.slow_io.0 && !is_missing(&m.state) {
            let n = m.slow_io.0 - o.slow_io.0;
            out.push((
                Level::Warning,
                format!("{name} is answering slowly"),
                format!(
                    "{n} request{} took over {} s (the slowest {:.0} s, {} since the array \
                     started). A disk that slows down is often retrying bad sectors, or its \
                     link is failing: check its health (SMART) and its cable.",
                    if n == 1 { "" } else { "s" },
                    crate::runtime::SLOW_IO.as_secs(),
                    m.slow_io.1 as f64 / 1000.0,
                    m.slow_io.0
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
                "Free some space, or add a disk. New files go to the other disks once a \
                 share's minimum free space is reached."
                    .into(),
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
        for c in [
            changes(Some(&snap()), &later, &Settings::default()),
            changes(Some(&s), &later, &Settings::default()),
        ] {
            assert!(!subjects(&c).iter().any(|s| s.contains("slowly")));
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
        // The same again: nothing new.
        assert!(changes(Some(&new), &new.clone(), &settings).is_empty());
        // Fuller: told again.
        let mut worse = new.clone();
        worse.usage[0].1 = 99;
        assert_eq!(
            subjects(&changes(Some(&new), &worse, &settings)),
            ["alert: Disk 1 is 99% full"]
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
        };
        assert_eq!(
            message_text("tower", &n),
            "b\n\ntower · warning · 1970-01-01 00:00 UTC"
        );
    }
}
