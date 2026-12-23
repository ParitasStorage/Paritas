//! The demo's Tailscale: it is turned on, logged in and out of, with no
//! network behind it.

use paritasd::tailscale::{Peer, TailscaleInfo, TailscaleSettings};
use std::sync::Mutex;

#[derive(Default)]
struct State {
    settings: TailscaleSettings,
    logged_in: bool,
}

/// The demo's Tailscale.
#[derive(Default)]
pub struct DemoTailscale(Mutex<State>);

impl std::fmt::Debug for DemoTailscale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoTailscale")
    }
}

impl DemoTailscale {
    pub fn info(&self) -> TailscaleInfo {
        let s = self.0.lock().unwrap();
        let base = TailscaleInfo {
            settings: s.settings.clone(),
            state: "off".into(),
            here: vec!["192.168.1.0/24".into()],
            ..TailscaleInfo::default()
        };
        let version = Some("1.106.6".to_string());
        match (s.settings.enabled, s.logged_in) {
            (false, _) => base,
            (true, false) => TailscaleInfo {
                state: "login".into(),
                login_url: Some("https://login.tailscale.com/a/demo".into()),
                version,
                ..base
            },
            (true, true) => {
                let peer = |name: &str, n: u8, os: &str, by: Option<&str>| Peer {
                    name: name.into(),
                    address: format!("100.64.0.{n}"),
                    os: os.into(),
                    online: by.is_some(),
                    by: by.map(str::to_string),
                };
                TailscaleInfo {
                    state: "on".into(),
                    version,
                    name: Some("paritas.example.ts.net".into()),
                    addresses: vec!["100.64.0.5".into(), "fd7a:115c:a1e0::5".into()],
                    network: Some("example.com".into()),
                    expires: Some("2027-06-21T09:30:00Z".into()),
                    // As if the administrator had not come to it yet.
                    waiting: base.settings.routes.clone(),
                    peers: vec![
                        peer("laptop", 6, "windows", Some("direct")),
                        peer("phone", 7, "iOS", Some("relay")),
                        peer("cabin", 8, "linux", None),
                    ],
                    ..base
                }
            }
        }
    }

    pub fn set(&self, mut settings: TailscaleSettings) -> Result<String, String> {
        settings.check()?;
        let mut s = self.0.lock().unwrap();
        s.settings = settings;
        Ok(match (s.settings.enabled, s.logged_in) {
            (false, _) => "Tailscale is off: it is still logged in, for when it is on again",
            (true, false) => "Tailscale is on: log in to add this server to your network",
            (true, true) => "Tailscale is set",
        }
        .into())
    }

    pub fn login(&self, login: bool, _key: Option<String>) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        if !s.settings.enabled {
            return Err("Tailscale is off: turn it on first".into());
        }
        s.logged_in = login;
        Ok(if login {
            "this server is in your network"
        } else {
            "this server has left your network"
        }
        .into())
    }
}
