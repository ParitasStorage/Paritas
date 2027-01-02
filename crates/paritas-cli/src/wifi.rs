//! `paritas wifi`: which networks there are, and joining one.

use crate::{CmdResult, ask_server, done, read_secret};
use paritasd::control::{Request, Response};
use paritasd::wifi::{HeardNetwork, Security, WifiAct, WifiInfo, WifiSettings};

/// What `paritas wifi` can do.
#[derive(clap::Subcommand, Debug)]
pub enum WifiAction {
    /// Listen for networks.
    Scan,
    /// Join a network, whose password is asked for. Where that does not work, the
    /// server goes back to the one it was in.
    Join {
        /// Its name.
        name: String,
        /// The country, by its two letters (DE, US): its rules say which
        /// channels may be used. Kept once it was given.
        #[arg(long)]
        country: Option<String>,
        /// It has no password.
        #[arg(long)]
        open: bool,
        /// It does not tell its name.
        #[arg(long)]
        hidden: bool,
        /// Read the password from standard input.
        #[arg(long)]
        stdin: bool,
    },
    /// Leave the network, and forget its password.
    Forget,
    /// Make the configuration of wpa_supplicant from the setting: for the
    /// system's own unit.
    #[command(hide = true)]
    WriteConfig,
    /// Open the Wi-Fi network PARITAS to set the server up in, if there is no
    /// cable: for the system's own unit.
    #[command(hide = true)]
    Hotspot {
        /// A wired port that does not count, for tests.
        #[arg(long)]
        but: Vec<String>,
    },
}

const NO_SERVER: &str = "this needs paritas serve running";

fn info() -> Result<WifiInfo, Box<dyn std::error::Error>> {
    match ask_server(&Request::Wifi)? {
        Some(Response::Wifi(info)) => Ok(*info),
        Some(Response::Error(e)) => Err(e.into()),
        Some(_) => Err("unexpected answer from paritas serve".into()),
        None => Err(NO_SERVER.into()),
    }
}

fn act(act: WifiAct) -> Result<Response, Box<dyn std::error::Error>> {
    ask_server(&Request::ActOnWifi { act })?.ok_or_else(|| NO_SERVER.into())
}

/// Shows Wi-Fi as it is, or does `action`.
pub fn run(action: Option<WifiAction>) -> CmdResult {
    match action {
        None => {
            print!("{}", shown(&info()?));
            Ok(())
        }
        Some(WifiAction::Scan) => match act(WifiAct::Scan)? {
            Response::WifiNetworks(found) => {
                print!("{}", heard(&found));
                Ok(())
            }
            other => done(other),
        },
        Some(WifiAction::Join {
            name,
            country,
            open,
            hidden,
            stdin,
        }) => {
            let known = info()?.network.map(|n| n.country);
            let country = country.map(|c| c.to_uppercase()).or(known);
            let country = country.ok_or("give the country, such as --country DE")?;
            let password = match open {
                true => None,
                false => Some(read_secret(stdin, &format!("Password of {name}: "))?),
            };
            println!("joining {name}: this takes up to half a minute");
            done(act(WifiAct::Join(WifiSettings {
                country,
                ssid: name,
                password,
                hidden,
            }))?)
        }
        Some(WifiAction::Forget) => done(act(WifiAct::Forget)?),
        Some(WifiAction::WriteConfig) => write_config(),
        Some(WifiAction::Hotspot { but }) => hotspot(&but),
    }
}

#[cfg(target_os = "linux")]
fn write_config() -> CmdResult {
    Ok(crate::remote::serve_wifi().write_config()?)
}

#[cfg(not(target_os = "linux"))]
fn write_config() -> CmdResult {
    Err(paritasd::wifi::NOT_MANAGED.into())
}

#[cfg(target_os = "linux")]
fn hotspot(but: &[String]) -> CmdResult {
    let password = std::path::Path::new(paritas_web::auth::DEFAULT_PASSWORD_FILE);
    let code = password.with_extension("code");
    let said = paritasd::hotspot::run(&crate::remote::serve_wifi(), password, &code, but)?;
    println!("{said}");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn hotspot(_: &[String]) -> CmdResult {
    Err(paritasd::wifi::NOT_MANAGED.into())
}

fn shown(info: &WifiInfo) -> String {
    if let Some(why) = &info.unavailable {
        return format!("{why}\n");
    }
    let mut out = match &info.network {
        Some(n) => format!("network    {} ({})\n", n.ssid, n.country),
        None => "network    none: `paritas wifi scan`, then `paritas wifi join NAME`\n".into(),
    };
    if info.adapters.is_empty() {
        out += "adapters   none\n";
    }
    for a in &info.adapters {
        let state = match &a.ssid {
            Some(ssid) => {
                let signal = a
                    .signal
                    .map_or_else(String::new, |s| format!(", signal {s}%"));
                let speed = a
                    .speed
                    .as_ref()
                    .map_or_else(String::new, |s| format!(", {s}"));
                format!("in {ssid}{signal}{speed}")
            }
            None => "in no network".into(),
        };
        let at = match a.addresses.is_empty() {
            true => String::new(),
            false => format!(", {}", a.addresses.join(", ")),
        };
        out += &format!("{:<10} {state}{at}\n", a.name);
    }
    out
}

fn heard(found: &[HeardNetwork]) -> String {
    if found.is_empty() {
        return "no network is heard\n".into();
    }
    let line = |n: &HeardNetwork| {
        let how = match n.security {
            Security::Open => ", open",
            Security::Password => "",
            Security::Other => ", not supported",
        };
        format!("{:>4}%  {}{how}\n", n.signal, n.ssid)
    };
    found.iter().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use paritasd::wifi::Adapter;

    #[test]
    fn what_is_shown() {
        let info = WifiInfo {
            adapters: vec![Adapter {
                name: "wlan0".into(),
                ssid: Some("Home".into()),
                signal: Some(70),
                speed: Some("867 Mbit/s".into()),
                addresses: vec!["192.0.2.7/24".into()],
            }],
            network: Some(WifiSettings {
                country: "DE".into(),
                ssid: "Home".into(),
                ..WifiSettings::default()
            }),
            ..WifiInfo::default()
        };
        assert_eq!(
            shown(&info),
            "network    Home (DE)\nwlan0      in Home, signal 70%, 867 Mbit/s, 192.0.2.7/24\n"
        );
        let one = HeardNetwork {
            ssid: "Cafe".into(),
            signal: 8,
            security: Security::Open,
        };
        assert_eq!(heard(&[one]), "   8%  Cafe, open\n");
    }
}
