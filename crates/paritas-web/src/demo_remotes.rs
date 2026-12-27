//! The demo's shares of other computers: one is there, and one is not. The
//! computer `nas` takes any user but `nobody`; no other answers.

use paritasd::remotes::{RemoteAction, RemoteShare, RemoteStatus, RemotesInfo, State};
use std::sync::Mutex;

const TB: u64 = 1_000_000_000_000;

/// The demo's remote shares.
pub struct DemoRemotes(Mutex<Vec<RemoteStatus>>);

impl std::fmt::Debug for DemoRemotes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoRemotes")
    }
}

/// How the demo's `share` is once it is tried.
fn tried(share: RemoteShare) -> RemoteStatus {
    let base = RemoteStatus {
        point: format!("/mnt/remotes/{}", share.name).into(),
        ..RemoteStatus::default()
    };
    let error = match (share.host.as_str(), share.user.as_str()) {
        ("nas" | "192.168.1.20", "nobody") => {
            Some("nas refused the user or the password, or nobody may not use it".to_owned())
        }
        ("nas" | "192.168.1.20", _) => None,
        (host, _) => Some(format!(
            "{host} does not answer: it is off, or takes no SMB"
        )),
    };
    match error {
        None => RemoteStatus {
            state: State::Connected,
            bytes: 8 * TB,
            free: 3 * TB,
            settings: share,
            ..base
        },
        Some(_) => RemoteStatus {
            state: State::Failed,
            error,
            settings: share,
            ..base
        },
    }
}

impl Default for DemoRemotes {
    fn default() -> DemoRemotes {
        let films = RemoteShare {
            name: "Old NAS Films".into(),
            host: "nas".into(),
            share: "films".into(),
            user: "anna".into(),
            password: paritasd::notify::KEPT.into(),
            read_only: true,
            automatic: true,
            ..RemoteShare::default()
        };
        let desk = RemoteShare {
            name: "Office PC".into(),
            host: "office-pc".into(),
            share: "Projects".into(),
            folder: "2026".into(),
            automatic: true,
            ..RemoteShare::default()
        };
        DemoRemotes(Mutex::new(vec![tried(desk), tried(films)]))
    }
}

impl DemoRemotes {
    pub fn info(&self) -> RemotesInfo {
        let mut shares = self.0.lock().unwrap().clone();
        shares.sort_by_key(|s| s.settings.name.to_lowercase());
        RemotesInfo {
            unavailable: None,
            shares,
        }
    }

    pub fn save(&self, mut share: RemoteShare, was: Option<&str>) -> Result<String, String> {
        share.check()?;
        if !share.password.is_empty() {
            share.password = paritasd::notify::KEPT.into();
        }
        let mut all = self.0.lock().unwrap();
        let name = share.name.clone();
        if was != Some(name.as_str()) && all.iter().any(|s| s.settings.name == name) {
            return Err(format!("there is a remote share {name} already"));
        }
        all.retain(|s| Some(s.settings.name.as_str()) != was);
        let new = tried(share);
        let answer = match &new.error {
            None => Ok(format!(
                "remote share {name} is at {}{}",
                new.point.display(),
                if new.settings.read_only {
                    ", to read only"
                } else {
                    ""
                }
            )),
            Some(e) => Err(format!(
                "remote share {name} is saved, but was not connected: {e} (it is tried again)"
            )),
        };
        all.push(new);
        answer
    }

    pub fn act(&self, name: &str, action: &RemoteAction) -> Result<String, String> {
        let mut all = self.0.lock().unwrap();
        let at = all.iter().position(|s| s.settings.name == name);
        let at = at.ok_or_else(|| format!("there is no remote share {name}"))?;
        match action {
            RemoteAction::Connect => {
                let now = tried(all[at].settings.clone());
                all[at] = now.clone();
                match now.error {
                    Some(e) => Err(e),
                    None => Ok(format!("remote share {name} is at {}", now.point.display())),
                }
            }
            RemoteAction::Disconnect { .. } => {
                (all[at].state, all[at].error) = (State::Off, None);
                Ok(format!("remote share {name} is disconnected"))
            }
            RemoteAction::Forget { .. } => {
                all.remove(at);
                Ok(format!(
                    "remote share {name} is forgotten: its files on the other computer stay"
                ))
            }
        }
    }
}
