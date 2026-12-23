//! `paritas tailscale`: reaching the server from elsewhere.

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

/// Transfers with other computers, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_transfers() -> paritasd::transfers::Transfers {
    use paritasd::transfers::{DEFAULT_CONFIG, Transfers};
    Transfers::new(crate::machines::managed().then(|| DEFAULT_CONFIG.into()))
}
