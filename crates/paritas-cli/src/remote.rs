//! `paritas tailscale`: reaching the server from elsewhere; and `paritas
//! transfers`: what is copied to and from elsewhere on a schedule.

use crate::machines::ask;
use crate::{CmdResult, done};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::tailscale::TailscaleInfo;

#[derive(Subcommand)]
pub enum TailscaleCommand {
    /// Show whether it is on, the server's name and addresses there, and
    /// the other devices.
    Show,
    /// Turn it on, or change what it does; what is not given stays.
    On {
        /// A network here the other devices may reach through the server,
        /// such as 192.168.1.0/24. Repeat for more: those given replace the
        /// ones there were. "none" for none.
        #[arg(long, value_name = "NETWORK")]
        route: Vec<String>,
        /// Offer to be the other devices' way to the internet.
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        exit_node: Option<bool>,
        /// Use the names the network gives devices (true).
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        names: Option<bool>,
        /// A coordination server of your own (Headscale); "tailscale" for
        /// Tailscale's.
        #[arg(long, value_name = "URL")]
        server: Option<String>,
    },
    /// Turn it off; it stays logged in.
    Off,
    /// Log the server in to your network: says where to, in a browser.
    Login {
        /// Log in with a key made in Tailscale's administration, read from
        /// standard input.
        #[arg(long)]
        key: bool,
    },
    /// Take the server out of your network.
    Logout,
}

/// What `paritas allowlist` changes.
#[derive(clap::Args)]
pub struct AllowlistChange {
    /// Use the allowlists (true), or let everyone reach everything (false).
    #[arg(long, value_name = "BOOL", action = clap::ArgAction::Set)]
    enabled: Option<bool>,
    /// The services everyone may reach, comma separated: web, shares, ssh,
    /// mirror, containers; "none" for none. Those given replace the ones
    /// there were.
    #[arg(long, value_name = "SERVICES", value_delimiter = ',')]
    open: Vec<String>,
    /// Networks and addresses that may reach the server too, comma separated,
    /// such as 203.0.113.0/24 or 2001:db8::/48; "none" for none. Those given
    /// replace the ones there were.
    #[arg(long, value_name = "NETWORKS", value_delimiter = ',')]
    networks: Vec<String>,
}

/// `paritas allowlist`.
pub fn allowlist_cmd(change: AllowlistChange) -> CmdResult {
    use paritasd::allowlist::Service;
    let info = match ask(Request::Allowlist)? {
        Response::Allowlist(info) => *info,
        Response::Error(e) => return Err(e.into()),
        _ => return Err("unexpected answer from paritas serve".into()),
    };
    if let Some(why) = info.unavailable {
        return Err(why.into());
    }
    let mut settings = info.settings.clone();
    settings.enabled = change.enabled.unwrap_or(settings.enabled);
    if !change.open.is_empty() {
        let names = change.open.iter().filter(|n| *n != "none");
        settings.open = names
            .map(|n| Service::parse(n.trim()))
            .collect::<Result<_, _>>()?;
    }
    if !change.networks.is_empty() {
        settings.networks = change.networks;
        settings.networks.retain(|n| n != "none");
    }
    settings.check()?;
    if settings != info.settings {
        return done(ask(Request::SetAllowlist { settings })?);
    }
    if let Some(e) = &info.error {
        println!("PROBLEM    not in use as chosen: {e}");
    }
    if !settings.enabled {
        println!("allowlists off: everyone who finds the server can reach it");
        return Ok(());
    }
    println!("allowlists on");
    println!(
        "always     private networks, Tailscale, {}",
        info.here.join(", ")
    );
    if !settings.networks.is_empty() {
        println!("also       {}", settings.networks.join(", "));
    }
    for s in Service::ALL {
        let who = if settings.open.contains(&s) {
            "everyone"
        } else {
            "these only"
        };
        println!("{:<10} {who}", s.name());
    }
    println!("refused    {} attempt(s) from elsewhere", info.refused);
    Ok(())
}

fn info() -> Result<TailscaleInfo, Box<dyn std::error::Error>> {
    match ask(Request::Tailscale)? {
        Response::Tailscale(info) => Ok(*info),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

/// `paritas tailscale`.
pub fn tailscale_cmd(action: TailscaleCommand) -> CmdResult {
    match action {
        TailscaleCommand::Show => {
            show(&info()?);
            Ok(())
        }
        TailscaleCommand::On {
            route,
            exit_node,
            names,
            server,
        } => {
            let mut settings = info()?.settings;
            settings.enabled = true;
            if !route.is_empty() {
                settings.routes = route.into_iter().filter(|r| r != "none").collect();
            }
            settings.exit_node = exit_node.unwrap_or(settings.exit_node);
            settings.names = names.unwrap_or(settings.names);
            if let Some(s) = server {
                settings.server = Some(s).filter(|s| s != "tailscale");
            }
            settings.check()?;
            done(ask(Request::SetTailscale { settings })?)?;
            where_to_log_in()
        }
        TailscaleCommand::Off => {
            let mut settings = info()?.settings;
            settings.enabled = false;
            done(ask(Request::SetTailscale { settings })?)
        }
        TailscaleCommand::Login { key: true } => {
            let mut key = String::new();
            std::io::stdin().read_line(&mut key)?;
            done(ask(Request::TailscaleLogin { key: Some(key) })?)
        }
        TailscaleCommand::Login { key: false } => {
            done(ask(Request::TailscaleLogin { key: None })?)?;
            where_to_log_in()
        }
        TailscaleCommand::Logout => done(ask(Request::TailscaleLogout)?),
    }
}

/// Says where to log in, once that is known.
fn where_to_log_in() -> CmdResult {
    for _ in 0..20 {
        let i = info()?;
        if i.state != "login" && i.state != "starting" {
            return Ok(());
        }
        if let Some(url) = i.login_url {
            println!("log in at {url}");
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    println!("no address to log in at yet: `paritas tailscale show` says it once there is");
    Ok(())
}

fn show(i: &TailscaleInfo) {
    if let Some(why) = &i.unavailable {
        println!("tailscale  {why}");
        return;
    }
    let state = match i.state.as_str() {
        "login" => "on, not logged in",
        "approval" => "on, waiting to be let in by the network's administrator",
        other => other,
    };
    println!("tailscale  {state}");
    if let Some(url) = &i.login_url {
        println!("log in at  {url}");
    }
    if let Some(n) = &i.name {
        println!("name       {n}");
    }
    if !i.addresses.is_empty() {
        println!("addresses  {}", i.addresses.join(", "));
    }
    if let Some(e) = &i.expires {
        println!("logged in  until {e}");
    }
    if !i.settings.routes.is_empty() {
        println!("networks   {}", i.settings.routes.join(", "));
    }
    if i.settings.exit_node {
        println!("exit node  offered");
    }
    if !i.waiting.is_empty() {
        println!(
            "to approve {} (in the network's administration)",
            i.waiting.join(", ")
        );
    }
    if let Some(s) = &i.settings.server {
        println!("server     {s}");
    }
    for h in &i.health {
        println!("it says    {h}");
    }
    if let Some(e) = &i.error {
        println!("error      {e}");
    }
    for p in &i.peers {
        let by =
            p.by.as_deref()
                .map(|b| format!(", {b}"))
                .unwrap_or_default();
        println!(
            "  {:<20} {:<16} {}{by}",
            p.name,
            p.address,
            if p.online { "connected" } else { "away" }
        );
    }
}

/// Tailscale, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_tailscale() -> paritasd::tailscale::Tailscale {
    use paritasd::tailscale::{DEFAULT_CONFIG, Tailscale};
    Tailscale::new(crate::machines::managed().then(|| DEFAULT_CONFIG.into()))
}

/// Wi-Fi, for `paritas serve` and its own unit.
#[cfg(target_os = "linux")]
pub fn serve_wifi() -> paritasd::wifi::Wifi {
    use paritasd::wifi::{DEFAULT_CONFIG, Wifi};
    Wifi::new(crate::machines::managed().then(|| DEFAULT_CONFIG.into()))
}

/// Transfers with other computers, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_transfers() -> paritasd::transfers::Transfers {
    use paritasd::transfers::{DEFAULT_CONFIG, Transfers};
    Transfers::new(crate::machines::managed().then(|| DEFAULT_CONFIG.into()))
}

#[derive(Subcommand)]
pub enum TransfersCommand {
    /// Show the transfers done on a schedule, and how they went.
    Show,
    /// Do one now, in the background.
    Run {
        /// Its name.
        name: String,
    },
    /// Do one no more. What it copied stays.
    Remove {
        /// Its name.
        name: String,
    },
}

/// `paritas transfers`: they are made on the web page (Tools › File
/// Transfer).
pub fn transfers_cmd(action: TransfersCommand) -> CmdResult {
    match action {
        TransfersCommand::Run { name } => done(ask(Request::RunPlan { name })?),
        TransfersCommand::Remove { name } => done(ask(Request::ForgetPlan { name })?),
        TransfersCommand::Show => {
            let info = match ask(Request::Transfers)? {
                Response::Transfers(info) => info,
                Response::Error(e) => return Err(e.into()),
                _ => return Err("unexpected answer from paritas serve".into()),
            };
            if let Some(why) = info.unavailable {
                println!("{why}");
                return Ok(());
            }
            if info.plans.is_empty() {
                println!("none on a schedule: make one on the web page, Tools › File Transfer");
            }
            for p in &info.plans {
                show_plan(p);
            }
            Ok(())
        }
    }
}

fn show_plan(p: &paritasd::plans::PlanInfo) {
    use paritasd::plans::{Ended, What};
    use paritasd::transfers::Direction;
    let t = &p.plan.transfer;
    let far = format!("{}:{}", t.remote.host, t.remote_path);
    let near = match (p.plan.what, t.path.as_str()) {
        (What::Settings, _) => "this server's settings".to_string(),
        (_, "") => t.place.clone(),
        (_, path) => format!("{}/{path}", t.place),
    };
    println!("{}", p.plan.name);
    match t.direction {
        Direction::Put => println!("  {near} -> {far}"),
        Direction::Get => println!("  {far} -> {near}"),
    }
    let next = match (p.plan.paused, p.next_in_days) {
        _ if p.running => ", under way".to_string(),
        (true, _) | (_, None) => ", paused".into(),
        (_, Some(0)) => ", next today".into(),
        (_, Some(n)) => format!(", next in {n} day(s)"),
    };
    println!("  {}{next}", p.plan.when());
    for run in p.runs.iter().take(5) {
        let how = match run.result {
            Ended::Done => "done",
            Ended::Failed => "FAILED",
            Ended::Cancelled => "cancelled",
            Ended::CutShort => "cut short",
        };
        println!("  {how} {}: {}", crate::ago(run.ended), run.message);
    }
}

#[derive(Subcommand)]
pub enum RemoteShareCommand {
    /// List them, and how they are.
    List,
    /// Mount one, new or changed: what is not given stays as it is.
    Set {
        /// What it is called here; it is at /mnt/remotes/<NAME>.
        name: String,
        /// The share, as //computer/share or //computer/share/folder.
        #[arg(long, value_name = "//COMPUTER/SHARE")]
        from: Option<String>,
        /// The user there, or "guest". The password is asked for.
        #[arg(long)]
        user: Option<String>,
        /// Read the password from standard input, one line.
        #[arg(long)]
        stdin: bool,
        /// The user's domain, if they are of one.
        #[arg(long)]
        domain: Option<String>,
        /// Nothing can be changed there from here (true).
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        read_only: Option<bool>,
        /// Mount it whenever the server runs (true, and so if not given).
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        automatic: Option<bool>,
        /// Refuse to go on unencrypted (SMB 3 only).
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        encrypt: Option<bool>,
        /// Which SMB is spoken: auto, 3, 2, or 1 (old, and not safe).
        #[arg(long, value_parser = ["auto", "3", "2", "1"])]
        smb: Option<String>,
    },
    /// Mount one now.
    Connect {
        /// Its name.
        name: String,
    },
    /// Unmount one, until it is connected again or the server starts anew.
    Disconnect {
        /// Its name.
        name: String,
        /// Even if something uses it.
        #[arg(long)]
        force: bool,
    },
    /// Unmount one, and forget it. Its files there stay.
    Remove {
        /// Its name.
        name: String,
        /// Even if something uses it.
        #[arg(long)]
        force: bool,
    },
}

/// `paritas remote-share`.
pub fn remotes_cmd(action: Option<RemoteShareCommand>) -> CmdResult {
    use paritasd::remotes::{RemoteAction, RemoteShare, Version};
    let act = |name, action| done(ask(Request::ActOnRemote { name, action })?);
    match action.unwrap_or(RemoteShareCommand::List) {
        RemoteShareCommand::List => {
            let info = remotes_info()?;
            if let Some(why) = &info.unavailable {
                println!("{why}");
            }
            if info.shares.is_empty() && info.unavailable.is_none() {
                println!("no share of another computer is mounted here");
            }
            for s in &info.shares {
                print_remote(s);
            }
            Ok(())
        }
        RemoteShareCommand::Set {
            name,
            from,
            user,
            stdin,
            domain,
            read_only,
            automatic,
            encrypt,
            smb,
        } => {
            let there = remotes_info()?.shares.into_iter();
            let old = there.map(|s| s.settings).find(|s| s.name == name);
            let was = old.as_ref().map(|s| s.name.clone());
            let mut share = old.unwrap_or(RemoteShare {
                name,
                automatic: true,
                ..RemoteShare::default()
            });
            if let Some(from) = from {
                share.host = from;
                share.port = None;
                (share.share, share.folder) = Default::default();
            } else if was.is_none() {
                return Err("say which share it is: --from //computer/share".into());
            }
            if let Some(user) = user {
                share.user = if user == "guest" { String::new() } else { user };
                share.password.clear();
            }
            share.domain = domain.unwrap_or(share.domain);
            share.read_only = read_only.unwrap_or(share.read_only);
            share.automatic = automatic.unwrap_or(share.automatic);
            share.encrypt = encrypt.unwrap_or(share.encrypt);
            share.version = match smb.as_deref() {
                None => share.version,
                Some("3") => Version::V3,
                Some("2") => Version::V2,
                Some("1") => Version::V1,
                Some(_) => Version::Auto,
            };
            share.check()?;
            if !share.user.is_empty() && (stdin || share.password.is_empty()) {
                share.password =
                    crate::ask_password(&format!("{} on {}", share.user, share.host), stdin)?;
            }
            done(ask(Request::SaveRemote { share, was })?)
        }
        RemoteShareCommand::Connect { name } => act(name, RemoteAction::Connect),
        RemoteShareCommand::Disconnect { name, force } => {
            act(name, RemoteAction::Disconnect { force })
        }
        RemoteShareCommand::Remove { name, force } => act(name, RemoteAction::Forget { force }),
    }
}

fn remotes_info() -> Result<paritasd::remotes::RemotesInfo, Box<dyn std::error::Error>> {
    match ask(Request::Remotes)? {
        Response::Remotes(info) => Ok(*info),
        Response::Error(why) => Err(why.into()),
        other => Err(format!("the server gave an unexpected answer: {other:?}").into()),
    }
}

fn print_remote(s: &paritasd::remotes::RemoteStatus) {
    use paritasd::notify::human_bytes;
    use paritasd::remotes::State;
    println!("{}", s.settings.name);
    let user = match s.settings.user.as_str() {
        "" => "a guest",
        user => user,
    };
    let mode = match s.settings.read_only {
        true => "read only",
        false => "read and write",
    };
    println!("  {} as {user}, {mode}", s.settings.address());
    let state = match s.state {
        State::Connected => format!(
            "connected, {} free of {}",
            human_bytes(s.free),
            human_bytes(s.bytes)
        ),
        State::Silent => "not answering now".into(),
        State::Failed => "not connected".into(),
        State::Off => "disconnected".into(),
    };
    println!("  {}: {state}", s.point.display());
    if let Some(e) = &s.error {
        println!("  {e}");
    }
}
