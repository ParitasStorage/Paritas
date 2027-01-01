//! `paritas notify` and `paritas smart`: notifications, where they are
//! sent, and a disk's health in detail with its self-tests.

use crate::{CmdResult, ask_server, done, print_disk_health};
use clap::Subcommand;
use paritasd::control::{DiskDetail, Request, Response};
use paritasd::notify::{self, Email, Level, Push, Security, Service, Settings};

#[derive(Subcommand)]
pub enum NotifyCommand {
    /// List the notifications kept, newest first.
    List {
        /// Only those not marked read.
        #[arg(long)]
        unread: bool,
    },
    /// Mark notifications read: those numbered, or all.
    Read {
        /// Their numbers, as listed.
        ids: Vec<u64>,
    },
    /// Empty the history.
    Clear,
    /// Make a notification, kept and sent like the server's own (for
    /// scripts).
    Send {
        /// How urgent it is.
        #[arg(long, value_parser = ["info", "warning", "alert"], default_value = "info")]
        level: String,
        /// What happened, in a line.
        subject: String,
        /// More about it.
        body: Option<String>,
    },
    /// Show where notifications are sent (secrets hidden), and how the last
    /// sending to each went.
    Show,
    /// Send notifications by email (SMTP). Settings not given are kept.
    Email {
        /// Stop sending email.
        #[arg(long, conflicts_with_all = ["server", "port", "security", "user", "password", "from", "to", "level"])]
        off: bool,
        /// The mail server, such as smtp.example.com.
        #[arg(long)]
        server: Option<String>,
        /// Its port, if not the usual one (587 for starttls, 465 for tls,
        /// 25 for none).
        #[arg(long)]
        port: Option<u16>,
        /// How the connection is protected.
        #[arg(long, value_parser = ["starttls", "tls", "none"])]
        security: Option<String>,
        /// The user name to log in with ("" for none).
        #[arg(long)]
        user: Option<String>,
        /// The password to log in with; "-" reads it from standard input.
        #[arg(long)]
        password: Option<String>,
        /// The sender, such as "Paritas <nas@example.com>".
        #[arg(long)]
        from: Option<String>,
        /// The recipients, comma-separated.
        #[arg(long, value_delimiter = ',')]
        to: Option<Vec<String>>,
        /// The least level sent.
        #[arg(long, value_parser = ["info", "warning", "alert"])]
        level: Option<String>,
    },
    /// Push services: ntfy, Gotify, Pushover, Telegram, Discord, Slack, or
    /// any webhook.
    Push {
        #[command(subcommand)]
        action: PushCommand,
    },
    /// Send notifications to a syslog server. Settings not given are kept.
    Syslog {
        /// Stop sending them there.
        #[arg(long, conflicts_with_all = ["server", "port", "transport", "facility", "level"])]
        off: bool,
        /// The server's name or address.
        #[arg(long)]
        server: Option<String>,
        /// Its port, if not 514.
        #[arg(long)]
        port: Option<u16>,
        /// How messages are sent.
        #[arg(long, value_parser = ["udp", "tcp"])]
        transport: Option<String>,
        /// What the server files them under: user, daemon, or local0 to
        /// local7.
        #[arg(long)]
        facility: Option<String>,
        /// The least level sent.
        #[arg(long, value_parser = ["info", "warning", "alert"])]
        level: Option<String>,
    },
    /// When a data disk counts as full, in percent: a warning, then an
    /// alert (0: never).
    DiskFull {
        /// The warning level.
        #[arg(long)]
        warning: Option<u8>,
        /// The alert level.
        #[arg(long)]
        alert: Option<u8>,
    },
    /// When notifications are sent: quiet hours, during which only alerts
    /// are, and a time of day at which information is sent together.
    When {
        /// Quiet hours, such as 22:00-07:00, or "off".
        #[arg(long, value_name = "FROM-TO")]
        quiet: Option<String>,
        /// Send information once a day at this time (HH:MM), or "off": as
        /// it comes. Warnings and alerts do not wait for it.
        #[arg(long, value_name = "TIME")]
        digest: Option<String>,
    },
    /// Trust a certificate authority of your own, beside the public ones:
    /// for a mail server or push service at home.
    Trust {
        /// Its certificate, a PEM file.
        #[arg(required_unless_present = "off")]
        file: Option<std::path::PathBuf>,
        /// Trust the public ones only.
        #[arg(long, conflicts_with = "file")]
        off: bool,
    },
    /// Send a test notification to every destination set up, and say how
    /// each went.
    Test,
}

#[derive(Subcommand)]
pub enum PushCommand {
    /// Add a push destination. Secrets given as "-" are read from standard
    /// input, one per line, in the order of the options.
    Add {
        /// The service.
        #[arg(value_parser = ["ntfy", "gotify", "pushover", "telegram", "discord", "slack", "webhook"])]
        service: String,
        /// ntfy: the topic's address (https://ntfy.sh/mytopic); Gotify: the
        /// server's; Discord, Slack: the webhook's (secret); webhook: where
        /// to post.
        #[arg(long)]
        url: Option<String>,
        /// ntfy (protected topics), Gotify, Pushover, Telegram: the token.
        #[arg(long)]
        token: Option<String>,
        /// Pushover: the user key.
        #[arg(long)]
        user: Option<String>,
        /// Telegram: the chat's id, or @channel.
        #[arg(long)]
        chat: Option<String>,
        /// The least level sent.
        #[arg(long, value_parser = ["info", "warning", "alert"], default_value = "warning")]
        level: String,
    },
    /// Remove a push destination, by its number in `paritas notify show`.
    Remove {
        /// Its number.
        number: usize,
    },
}

#[derive(Subcommand)]
pub enum SmartCommand {
    /// Show a member's disk in detail: its SMART values, its self-tests,
    /// and its health history.
    Show {
        /// The member: disk2, P, parity Q, …
        member: String,
    },
    /// Start a SMART self-test on a member's disk: a short one (minutes)
    /// unless --long (hours: it reads the whole disk). A notification tells
    /// how it ends.
    Test {
        /// The member: disk2, P, parity Q, …
        member: String,
        /// An extended test.
        #[arg(long)]
        long: bool,
        /// Stop the test running instead.
        #[arg(long, conflicts_with = "long")]
        abort: bool,
    },
    /// Set how often each disk of the array runs an extended self-test by
    /// itself, one disk at a time. Needs paritas serve.
    Schedule {
        /// The days between a disk's tests, from 7 to 365; 0 for never.
        #[arg(long, value_name = "DAYS")]
        every: u32,
    },
    /// Acknowledge a member disk's warning counts (reallocated and pending
    /// sectors, link errors) as they are now: they warn no more until they
    /// grow. Needs paritas serve.
    Ack {
        /// The member: disk2, P, parity Q, …
        member: String,
        /// Forget the acknowledgement instead: the counts warn again.
        #[arg(long)]
        undo: bool,
    },
}

/// Answers a notification request: through the server if it runs, otherwise
/// directly with the files it uses.
fn ask(req: Request) -> Result<Response, Box<dyn std::error::Error>> {
    if let Some(r) = ask_server(&req)? {
        return Ok(r);
    }
    let local = notify::Notifier::new(
        notify::DEFAULT_SETTINGS.into(),
        notify::DEFAULT_HISTORY.into(),
    );
    if let Request::Notify {
        level,
        subject,
        body,
    } = &req
    {
        // Sent now: this process ends right after.
        let results = local.notify_now(*level, subject, body);
        let failed: Vec<String> = results
            .iter()
            .filter_map(|d| d.error.as_ref().map(|e| format!("{}: {e}", d.destination)))
            .collect();
        return Ok(if failed.is_empty() {
            Response::Done("notification made".into())
        } else {
            Response::Error(format!(
                "notification kept, but sending failed: {}",
                failed.join("; ")
            ))
        });
    }
    notify::answer(&local, req).map_err(|_| "unexpected request".into())
}

fn level(s: &str) -> Level {
    Level::parse(s).expect("checked by clap")
}

fn secret(value: String, what: &str) -> Result<String, Box<dyn std::error::Error>> {
    if value != "-" {
        return Ok(value);
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let line = line.trim().to_owned();
    if line.is_empty() {
        return Err(format!("no {what} on standard input").into());
    }
    Ok(line)
}

fn settings() -> Result<Settings, Box<dyn std::error::Error>> {
    match ask(Request::NotifySettings)? {
        Response::NotifySettings(info) => Ok(info.settings),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

fn save(settings: Settings) -> CmdResult {
    done(ask(Request::SetNotifySettings { settings })?)
}

pub fn notify_cmd(action: NotifyCommand) -> CmdResult {
    match action {
        NotifyCommand::List { unread } => match ask(Request::Notifications)? {
            Response::Notifications(list) => {
                let shown: Vec<_> = list
                    .notifications
                    .iter()
                    .filter(|n| !unread || !n.read)
                    .collect();
                if shown.is_empty() {
                    println!("no notifications{}", if unread { " unread" } else { "" });
                }
                for n in shown {
                    println!(
                        "{:>4}  {}  {:<7}  {}{}",
                        n.id,
                        notify::format_time(n.time),
                        n.level.name(),
                        n.subject,
                        if n.read { "" } else { "  (unread)" }
                    );
                    if !n.body.is_empty() {
                        println!("      {}", n.body);
                    }
                }
                Ok(())
            }
            other => done(other),
        },
        NotifyCommand::Read { ids } => done(ask(Request::ReadNotifications {
            ids: (!ids.is_empty()).then_some(ids),
        })?),
        NotifyCommand::Clear => done(ask(Request::ClearNotifications)?),
        NotifyCommand::Send {
            level: l,
            subject,
            body,
        } => done(ask(Request::Notify {
            level: level(&l),
            subject,
            body: body.unwrap_or_default(),
        })?),
        NotifyCommand::Show => match ask(Request::NotifySettings)? {
            Response::NotifySettings(info) => {
                print_settings(&info);
                Ok(())
            }
            other => done(other),
        },
        NotifyCommand::Email {
            off,
            server,
            port,
            security,
            user,
            password,
            from,
            to,
            level: l,
        } => {
            let mut s = settings()?;
            if off {
                s.email = None;
                return save(s);
            }
            let new = s.email.is_none();
            if new && (server.is_none() || from.is_none() || to.is_none()) {
                return Err("give --server, --from and --to to set up email".into());
            }
            let e = s.email.get_or_insert_with(|| Email {
                level: Level::Warning,
                ..Email::default()
            });
            if let Some(v) = server {
                e.server = v;
            }
            if port.is_some() {
                e.port = port;
            }
            if let Some(v) = security {
                e.security = match v.as_str() {
                    "tls" => Security::Tls,
                    "none" => Security::None,
                    _ => Security::Starttls,
                };
            }
            if let Some(v) = user {
                if v.is_empty() {
                    e.password.clear();
                }
                e.username = v;
            }
            if let Some(v) = password {
                e.password = secret(v, "password")?;
            }
            if let Some(v) = from {
                e.from = v;
            }
            if let Some(v) = to {
                e.to = v
                    .into_iter()
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty())
                    .collect();
            }
            if let Some(v) = l {
                e.level = level(&v);
            }
            save(s)
        }
        NotifyCommand::Push { action } => {
            let mut s = settings()?;
            match action {
                PushCommand::Add {
                    service,
                    url,
                    token,
                    user,
                    chat,
                    level: l,
                } => {
                    let need = |v: Option<String>,
                                opt: &str|
                     -> Result<String, Box<dyn std::error::Error>> {
                        let v = v.ok_or_else(|| format!("{service} needs --{opt}"))?;
                        secret(v, opt)
                    };
                    let service = match service.as_str() {
                        "ntfy" => Service::Ntfy {
                            url: need(url, "url")?,
                            token: token
                                .map(|t| secret(t, "token"))
                                .transpose()?
                                .unwrap_or_default(),
                        },
                        "gotify" => Service::Gotify {
                            url: need(url, "url")?,
                            token: need(token, "token")?,
                        },
                        "pushover" => Service::Pushover {
                            user: need(user, "user")?,
                            token: need(token, "token")?,
                        },
                        "telegram" => Service::Telegram {
                            token: need(token, "token")?,
                            chat: need(chat, "chat")?,
                        },
                        "discord" => Service::Discord {
                            url: need(url, "url")?,
                        },
                        "slack" => Service::Slack {
                            url: need(url, "url")?,
                        },
                        _ => Service::Webhook {
                            url: need(url, "url")?,
                        },
                    };
                    s.push.push(Push {
                        id: 0,
                        service,
                        level: level(&l),
                    });
                }
                PushCommand::Remove { number } => {
                    if number == 0 || number > s.push.len() {
                        return Err(format!(
                            "no push destination {number}: there {}",
                            match s.push.len() {
                                0 => "are none".to_owned(),
                                1 => "is 1".to_owned(),
                                n => format!("are {n}"),
                            }
                        )
                        .into());
                    }
                    s.push.remove(number - 1);
                }
            }
            save(s)
        }
        NotifyCommand::DiskFull { warning, alert } => {
            let mut s = settings()?;
            if let Some(w) = warning {
                s.usage_warning = w;
            }
            if let Some(a) = alert {
                s.usage_alert = a;
            }
            save(s)
        }
        NotifyCommand::Syslog {
            off,
            server,
            port,
            transport,
            facility,
            level: l,
        } => {
            let mut s = settings()?;
            if off {
                s.syslog = None;
                return save(s);
            }
            if s.syslog.is_none() && server.is_none() {
                return Err("give --server to set up syslog".into());
            }
            let to = s.syslog.get_or_insert_with(|| notify::Syslog {
                facility: "daemon".into(),
                ..notify::Syslog::default()
            });
            if let Some(v) = server {
                to.server = v;
            }
            if port.is_some() {
                to.port = port;
            }
            if let Some(v) = transport {
                to.transport = match v.as_str() {
                    "tcp" => notify::Transport::Tcp,
                    _ => notify::Transport::Udp,
                };
            }
            if let Some(v) = facility {
                to.facility = v;
            }
            if let Some(v) = l {
                to.level = level(&v);
            }
            save(s)
        }
        NotifyCommand::When { quiet, digest } => {
            let mut s = settings()?;
            match quiet.as_deref() {
                None => {}
                Some("off") => s.quiet = None,
                Some(q) => {
                    let (from, to) = q
                        .split_once('-')
                        .ok_or("quiet hours are given as FROM-TO, such as 22:00-07:00")?;
                    s.quiet = Some(paritasd::quiet::Quiet {
                        from: from.trim().into(),
                        to: to.trim().into(),
                    });
                }
            }
            match digest.as_deref() {
                None => {}
                Some("off") => s.digest = None,
                Some(d) => s.digest = Some(d.into()),
            }
            save(s)
        }
        NotifyCommand::Trust { file, .. } => {
            let mut s = settings()?;
            s.authority = file
                .map(|f| std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display())))
                .transpose()?;
            save(s)
        }
        NotifyCommand::Test => done(ask(Request::TestNotify { settings: None })?),
    }
}

fn print_settings(info: &notify::NotifyInfo) {
    let s = &info.settings;
    let last = |dest: &str| {
        info.deliveries
            .iter()
            .find(|d| d.destination == dest)
            .map(|d| {
                let last = match &d.error {
                    None => format!("; last sent {}", notify::format_time(d.time)),
                    Some(e) => {
                        format!("; last sending failed {}: {e}", notify::format_time(d.time))
                    }
                };
                match (d.waiting, d.retry_at) {
                    (0, _) => last,
                    (n, Some(at)) => format!(
                        "{last}; {n} waiting, tried again {}",
                        notify::format_time(at)
                    ),
                    (n, None) => format!("{last}; {n} waiting"),
                }
            })
            .unwrap_or_default()
    };
    match &s.email {
        None => println!("email: off"),
        Some(e) => {
            println!(
                "email: {} and up, to {}{}",
                e.level.name(),
                e.to.join(", "),
                last("email")
            );
            println!(
                "  from {} through {}:{} ({}){}",
                e.from,
                e.server,
                e.port.unwrap_or(e.security.port()),
                match e.security {
                    Security::Starttls => "STARTTLS",
                    Security::Tls => "TLS",
                    Security::None => "no encryption",
                },
                if e.username.is_empty() {
                    String::new()
                } else {
                    format!(", as {}", e.username)
                }
            );
        }
    }
    if s.push.is_empty() {
        println!("push: none");
    }
    for (i, p) in s.push.iter().enumerate() {
        let label = p.service.label();
        println!(
            "push {}: {label}, {} and up{}",
            i + 1,
            p.level.name(),
            last(&label)
        );
    }
    let pct = |v: u8| {
        if v == 0 {
            "never".to_owned()
        } else {
            format!("{v}%")
        }
    };
    println!(
        "disk full: warning at {}, alert at {}",
        pct(s.usage_warning),
        pct(s.usage_alert)
    );
    match &s.syslog {
        Some(to) => println!(
            "syslog:    {} port {} over {}, as {}, from {}",
            to.server,
            to.port.unwrap_or(514),
            match to.transport {
                notify::Transport::Udp => "UDP",
                notify::Transport::Tcp => "TCP",
            },
            to.facility,
            to.level.name()
        ),
        None => println!("syslog:    off"),
    }
    match &s.quiet {
        Some(q) => println!("quiet:     from {} to {}: alerts only", q.from, q.to),
        None => println!("quiet:     never"),
    }
    match &s.digest {
        Some(d) => println!("info:      together, every day at {d}"),
        None => println!("info:      as it comes"),
    }
}

pub fn smart_cmd(action: SmartCommand) -> CmdResult {
    match action {
        SmartCommand::Show { member } => {
            let detail = match ask_server(&Request::DiskDetail {
                member: member.clone(),
            })? {
                Some(Response::DiskDetail(d)) => d,
                Some(other) => return done(other),
                None => local_detail(&member)?,
            };
            print_detail(&detail);
            Ok(())
        }
        SmartCommand::Schedule { every } => {
            match ask_server(&Request::SetSelfTests { every_days: every })? {
                Some(r) => done(r),
                None => {
                    Err("paritas serve is not running: self-tests are scheduled through it".into())
                }
            }
        }
        SmartCommand::Ack { member, undo } => {
            match ask_server(&Request::AcknowledgeHealth { member, undo })? {
                Some(r) => done(r),
                None => Err(
                    "paritas serve is not running: health counts are acknowledged through it"
                        .into(),
                ),
            }
        }
        SmartCommand::Test {
            member,
            long,
            abort,
        } => {
            let test = if abort {
                paritasd::health::SelfTest::Abort
            } else if long {
                paritasd::health::SelfTest::Long
            } else {
                paritasd::health::SelfTest::Short
            };
            match ask_server(&Request::SelfTest {
                member: member.clone(),
                test,
            })? {
                Some(r) => done(r),
                None => local_test(&member, test),
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn local_disk(member: &str) -> Result<(String, std::path::PathBuf), Box<dyn std::error::Error>> {
    let m = paritasd::names::parse_member(member)?;
    let name = paritasd::names::member_name(m);
    let find = paritasd::serve::Find::default();
    let disk = find
        .array_members()
        .into_iter()
        .find(|(x, _)| *x == m)
        .map(|(_, p)| p)
        .ok_or_else(|| format!("{name} was not found"))?;
    Ok((name, disk))
}

#[cfg(target_os = "linux")]
fn local_detail(member: &str) -> Result<DiskDetail, Box<dyn std::error::Error>> {
    use paritasd::health;
    let (name, disk) = local_disk(member)?;
    let h = health::read(&disk, &health::Limits::default());
    let log = health::HealthLog::new(Some(health::DEFAULT_HISTORY_DIR.into()));
    Ok(DiskDetail {
        about: Some(paritasd::control::DiskAbout::of(&disk)),
        name,
        history: log.read(&h),
        temperatures: Vec::new(),
        self_tests: health::self_tests(&disk, false),
        health: Some(h),
        disk: Some(disk),
    })
}

#[cfg(not(target_os = "linux"))]
fn local_detail(_: &str) -> Result<DiskDetail, Box<dyn std::error::Error>> {
    Err("reading disk health needs Linux".into())
}

#[cfg(target_os = "linux")]
fn local_test(member: &str, test: paritasd::health::SelfTest) -> CmdResult {
    let (name, disk) = local_disk(member)?;
    paritasd::health::start_self_test(&disk, test).map_err(|e| format!("{name}: {e}"))?;
    match test {
        paritasd::health::SelfTest::Abort => println!("{name}: self-test stopped"),
        _ => println!(
            "{name}: {} self-test started; see how it went with `paritas smart show {member}`",
            test.name()
        ),
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn local_test(_: &str, _: paritasd::health::SelfTest) -> CmdResult {
    Err("self-tests need Linux".into())
}

fn print_detail(d: &DiskDetail) {
    match &d.health {
        Some(h) => {
            print_disk_health(&d.name, d.disk.as_deref(), h);
            for a in &h.acknowledged {
                println!("  acknowledged: {a} (paritas smart ack --undo to warn again)");
            }
        }
        None => println!(
            "{}{}: health not read yet",
            d.name,
            d.disk
                .as_ref()
                .map(|p| format!(" ({})", p.display()))
                .unwrap_or_default()
        ),
    }
    let t = &d.self_tests;
    print!("self-tests: ");
    match (t.running, &t.note) {
        (Some(left), _) => println!("one is running, {left}% left"),
        (None, Some(note)) => println!("{note}"),
        (None, None) if !t.supported => println!("not supported by this disk"),
        (None, None) => match t.minutes {
            Some((short, long)) => {
                println!("none running (short: about {short} min, extended: about {long} min)")
            }
            None => println!("none running"),
        },
    }
    for e in t.log.iter().take(10) {
        println!(
            "  {:<20} {:<36} {}{}",
            e.kind,
            e.status,
            e.hours.map(|h| format!("at {h} h")).unwrap_or_default(),
            e.lba
                .map(|l| format!(", first bad sector {l}"))
                .unwrap_or_default()
        );
    }
    if let Some(h) = &d.health {
        print_attributes(&h.attributes);
    }
    if d.history.is_empty() {
        println!("history: none yet (kept per disk by serial number)");
        return;
    }
    println!("history (oldest first):");
    for r in &d.history {
        let mut facts = vec![r.state.name().to_owned()];
        if let Some(t) = r.temperature {
            facts.push(crate::degrees(&format!("{t} °C")));
        }
        for (label, value) in [
            ("reallocated", r.reallocated),
            ("pending", r.pending),
            ("uncorrectable", r.uncorrectable),
            ("CRC errors", r.crc_errors),
            ("media errors", r.media_errors),
        ] {
            if let Some(v) = value.filter(|&v| v > 0) {
                facts.push(format!("{label} {v}"));
            }
        }
        println!("  {}  {}", notify::format_time(r.time), facts.join(", "));
    }
}

/// The SMART attribute table, as smartctl -A shows it.
fn print_attributes(attributes: &[paritasd::health::SmartAttribute]) {
    if attributes.is_empty() {
        return;
    }
    let n = |v: Option<u64>| v.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
    println!("attributes:");
    if attributes.iter().any(|a| a.id.is_some()) {
        println!(
            "  {:>3}  {:<26} {:>5} {:>5} {:>6}  raw",
            "id", "name", "value", "worst", "thresh"
        );
    }
    for a in attributes {
        let failed = match a.failed.as_deref() {
            Some("now") => "  FAILING NOW",
            Some(_) => "  failed in the past",
            None => "",
        };
        match a.id {
            Some(id) => println!(
                "  {id:>3}  {:<26} {:>5} {:>5} {:>6}  {}{failed}",
                a.name,
                n(a.value),
                n(a.worst),
                n(a.threshold),
                a.raw
            ),
            None => println!("  {:<32} {}", a.name, a.raw),
        }
    }
}
