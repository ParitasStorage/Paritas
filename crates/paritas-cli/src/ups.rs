//! `paritas ups`: a battery the server is plugged into.

use crate::machines::ask;
use crate::{CmdResult, done};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::ups::{Source, UpsInfo};

#[derive(Subcommand)]
pub enum UpsCommand {
    /// Show whether the power is on, the battery, and when the server shuts
    /// down.
    Show,
    /// Watch the UPS, or change when the server shuts down; what is not
    /// given stays.
    On {
        /// The UPS is on another computer that runs a NUT server: [NAME@]HOST[:PORT].
        /// "usb" for one on a USB cable here.
        #[arg(long, value_name = "WHERE")]
        from: Option<String>,
        /// Shut down once the battery holds this much or less, in percent
        /// (40).
        #[arg(long, value_name = "PERCENT")]
        below: Option<u8>,
        /// Shut down once it lasts this many minutes or less (5); 0 for
        /// not.
        #[arg(long, value_name = "MINUTES")]
        minutes_left: Option<u32>,
        /// Shut down after this many minutes without power; 0 for not (0).
        #[arg(long, value_name = "MINUTES")]
        after: Option<u32>,
    },
    /// Watch it no longer.
    Off,
}

fn info() -> Result<UpsInfo, Box<dyn std::error::Error>> {
    match ask(Request::Ups)? {
        Response::Ups(info) => Ok(*info),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

/// `rack@nas:3493`: the name, the host and the port.
fn place(from: &str) -> Result<(String, String, u16), String> {
    let (name, rest) = from.split_once('@').unwrap_or(("", from));
    let (host, port) = match rest.rsplit_once(':') {
        // An IPv6 address without a port has more of them.
        Some((h, p)) if !h.contains(':') || h.ends_with(']') => {
            (h, p.parse().map_err(|_| format!("{p:?} is not a port"))?)
        }
        _ => (rest, 0),
    };
    Ok((name.into(), host.into(), port))
}

/// `paritas ups`.
pub fn ups_cmd(action: UpsCommand) -> CmdResult {
    let mut settings = info()?.settings;
    match action {
        UpsCommand::Show => {
            show(&info()?);
            return Ok(());
        }
        UpsCommand::On {
            from,
            below,
            minutes_left,
            after,
        } => {
            settings.enabled = true;
            match from.as_deref() {
                None => {}
                Some("usb") => settings.source = Source::Usb,
                Some(from) => {
                    settings.source = Source::Network;
                    (settings.name, settings.host, settings.port) = place(from)?;
                }
            }
            settings.below_percent = below.unwrap_or(settings.below_percent);
            settings.below_minutes = minutes_left.unwrap_or(settings.below_minutes);
            settings.after_minutes = after.unwrap_or(settings.after_minutes);
            settings.check()?;
        }
        UpsCommand::Off => settings.enabled = false,
    }
    done(ask(Request::SetUps { settings })?)
}

fn show(i: &UpsInfo) {
    if let Some(why) = &i.unavailable {
        println!("{why}");
        return;
    }
    let state = match i.state.as_str() {
        "mains" => "the power is on",
        "battery" => "on battery: the power is out",
        "stopping" => "the server is shutting down",
        "silent" => "does not answer",
        other => other,
    };
    println!("ups        {state}");
    if let Some(r) = &i.reading {
        println!("model      {}", r.model);
        if let Some(c) = r.charge {
            let charging = if r.charging { ", charging" } else { "" };
            println!("battery    {c}%{charging}");
        }
        if let Some(s) = r.seconds_left {
            println!("lasts      about {} min", s / 60);
        }
        if let Some(l) = r.load {
            let watts = r.watts.map(|w| format!(", {w} W")).unwrap_or_default();
            println!("load       {l}%{watts}");
        }
        if r.replace {
            println!("warning    its battery is worn out");
        }
        if r.overload {
            println!("warning    it carries too much");
        }
    }
    if let Some(e) = &i.error {
        println!("error      {e}");
    }
    let s = &i.settings;
    if s.enabled {
        let mut when = vec![format!("at {}% charge", s.below_percent)];
        if s.below_minutes > 0 {
            when.push(format!("with {} min left", s.below_minutes));
        }
        if s.after_minutes > 0 {
            when.push(format!("after {} min without power", s.after_minutes));
        }
        println!("shuts down {}, whichever is first", when.join(", "));
    }
}

/// The UPS, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_ups() -> paritasd::ups::Ups {
    use paritasd::ups::{DEFAULT_CONFIG, Ups};
    Ups::new(crate::machines::managed().then(|| DEFAULT_CONFIG.into()))
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn places() {
        let is = |from: &str, name: &str, host: &str, port: u16| {
            assert_eq!(place(from).unwrap(), (name.into(), host.into(), port));
        };
        is("nas.lan", "", "nas.lan", 0);
        is("rack@nas:3500", "rack", "nas", 3500);
        is("ups@fd00::5", "ups", "fd00::5", 0);
        is("ups@[fd00::5]:3493", "ups", "[fd00::5]", 3493);
        assert!(place("nas:x").is_err());
    }
}
