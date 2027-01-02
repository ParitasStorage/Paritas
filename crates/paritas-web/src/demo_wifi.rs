//! Wi-Fi in the demo: an adapter, and some networks, of which one is joined with
//! any password that is long enough, but for the one that says no.

use paritasd::wifi::{Adapter, HeardNetwork, Security, WifiAct, WifiInfo, WifiSettings};
use std::sync::Mutex;

/// What the demo's server is in.
#[derive(Debug, Default)]
pub(crate) struct DemoWifi {
    joined: Mutex<Option<WifiSettings>>,
}

/// The networks around it.
pub(crate) fn heard() -> Vec<HeardNetwork> {
    let one = |ssid: &str, signal, security| HeardNetwork {
        ssid: ssid.into(),
        signal,
        security,
    };
    vec![
        one("Home", 86, Security::Password),
        one("Home Upstairs", 58, Security::Password),
        one("Guests", 54, Security::Open),
        one("Office", 31, Security::Other),
    ]
}

impl DemoWifi {
    pub(crate) fn info(&self) -> WifiInfo {
        let joined = self.joined.lock().unwrap().clone();
        let signal = |s: &WifiSettings| heard().into_iter().find(|h| h.ssid == s.ssid);
        WifiInfo {
            unavailable: None,
            adapters: vec![Adapter {
                name: "wlan0".into(),
                ssid: joined.as_ref().map(|s| s.ssid.clone()),
                signal: joined.as_ref().and_then(signal).map(|h| h.signal),
                speed: joined.as_ref().map(|_| "867 Mbit/s".into()),
                addresses: joined.iter().map(|_| "192.0.2.23/24".into()).collect(),
            }],
            secured: joined.as_ref().is_some_and(|s| s.password.is_some()),
            network: joined.map(|s| WifiSettings {
                password: None,
                ..s
            }),
            countries: [
                ("AT", "Austria"),
                ("DE", "Germany"),
                ("US", "United States"),
            ]
            .map(|(code, name)| (code.into(), name.into()))
            .into(),
        }
    }

    pub(crate) fn act(&self, act: WifiAct) -> Result<String, String> {
        let mut joined = self.joined.lock().unwrap();
        match act {
            WifiAct::Scan => Err("that is asked for by itself".into()),
            WifiAct::Join(new) => {
                new.check()?;
                if new.password.as_deref() == Some("wrong password") {
                    let back = joined.as_ref();
                    let back = back.map_or_else(String::new, |o| {
                        format!(", and the server goes back to {}", o.ssid)
                    });
                    return Err(format!(
                        "{} was not joined: the password is not right{back}",
                        new.ssid
                    ));
                }
                let said = format!("joined {}: the address is 192.0.2.23", new.ssid);
                *joined = Some(new);
                Ok(said)
            }
            WifiAct::Forget => {
                joined.take().ok_or("no Wi-Fi network is set")?;
                Ok("the server left the Wi-Fi network, and forgot its password".into())
            }
        }
    }
}
