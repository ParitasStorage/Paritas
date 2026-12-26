//! The demo's Mirror Backup: a server at another place that takes this one's
//! copies, and one that sends its own here, with no network behind it.

use paritasd::control::Request;
use paritasd::mirror_backup::receiving::{ReceivingInfo, ReceivingSettings, SenderInfo};
use paritasd::mirror_backup::sending::{Copy, CopyInfo, SendingInfo, Sent, ServerInfo, Version};
use paritasd::mirror_backup::{Invitation, Key};
use paritasd::plans::Ended;
use serde_json::{Value, json};
use std::sync::Mutex;

struct State {
    key: String,
    sending: SendingInfo,
    receiving: ReceivingInfo,
    invited: u64,
}

/// The demo's Mirror Backup.
pub struct DemoMirror(Mutex<State>);

impl std::fmt::Debug for DemoMirror {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoMirror")
    }
}

const DAY: u64 = 86_400;

fn sent(days_ago: u64, bytes: u64, result: Ended, message: &str) -> Sent {
    let started = paritasd::notify::now().saturating_sub(days_ago * DAY + 5 * 3600);
    Sent {
        started,
        ended: started + 640,
        result,
        message: message.into(),
        bytes,
    }
}

fn copy(share: &str, at: &str, next: u32, runs: Vec<Sent>) -> CopyInfo {
    CopyInfo {
        copy: Copy {
            share: share.into(),
            to: "m1".into(),
            at: at.into(),
            limit: Some(2000),
            keep: paritasd::snapshots::Keep {
                daily: 30,
                weekly: 12,
                monthly: 24,
                ..Default::default()
            },
            ..Copy::default()
        },
        running: false,
        next_in_days: Some(next),
        runs,
    }
}

impl Default for DemoMirror {
    fn default() -> DemoMirror {
        let good = "18240 files are there as they are now; 1.2 GiB of them were new or changed";
        let away = "cabin is not reached on any of its addresses";
        let sending = SendingInfo {
            key: true,
            key_noted: true,
            servers: vec![ServerInfo {
                name: "m1".into(),
                label: "cabin".into(),
                addresses: vec!["100.64.0.8".into()],
            }],
            copies: vec![
                copy(
                    "backup",
                    "02:00",
                    1,
                    vec![
                        sent(0, 1_288_490_188, Ended::Done, good),
                        sent(1, 0, Ended::Failed, away),
                        sent(2, 734_003_200, Ended::Done, good),
                    ],
                ),
                copy("media", "03:30", 1, vec![sent(0, 0, Ended::Failed, away)]),
            ],
        };
        let receiving = ReceivingInfo {
            settings: ReceivingSettings {
                enabled: true,
                share: "backup".into(),
                room: Some(2048),
            },
            running: true,
            senders: vec![SenderInfo {
                name: "m2".into(),
                label: "Ann’s server".into(),
                invited: paritasd::notify::now() - 40 * DAY,
                used: true,
                last: Some(paritasd::notify::now() - DAY / 3),
                removes: true,
                alarm: false,
            }],
            ..ReceivingInfo::default()
        };
        DemoMirror(Mutex::new(State {
            key: Key::new().text().into(),
            sending,
            receiving,
            invited: 2,
        }))
    }
}

/// A line that says it was done.
fn done(words: String) -> Result<Value, String> {
    Ok(json!({ "done": words }))
}

impl DemoMirror {
    /// What the server would answer; `shares` are the names there are.
    pub fn answer(&self, req: Request, shares: &[String]) -> Result<Value, String> {
        let mut s = self.0.lock().unwrap();
        let s = &mut *s;
        match req {
            Request::MirrorSending => Ok(json!(s.sending)),
            Request::MirrorReceiving => Ok(json!(s.receiving)),
            Request::MirrorKey => {
                s.sending.key = true;
                Ok(json!(s.key))
            }
            Request::EnterMirrorKey { key } => {
                if Key::read(&key)?.text() != s.key {
                    return Err(
                        "this is not the key of this server's copies: compare it with \
                                what you wrote down"
                            .into(),
                    );
                }
                s.sending.key_noted = true;
                done("that is the key: keep it where a fire here does not reach it".into())
            }
            Request::AcceptMirror { invitation } => {
                let i = Invitation::read(&invitation)?;
                let label = i.server.clone();
                s.sending.servers.push(ServerInfo {
                    name: i.name,
                    label: i.server,
                    addresses: i.addresses,
                });
                s.sending.key = true;
                done(format!("{label}: it is ready to take copies in"))
            }
            Request::ForgetMirror { name } => {
                s.sending.servers.retain(|x| x.name != name);
                s.sending.copies.retain(|c| c.copy.to != name);
                done("nothing is sent there any more: the copies stay".into())
            }
            Request::SaveMirrorCopy { copy } => {
                if !shares.contains(&copy.share) {
                    return Err(format!("there is no share {}", copy.share));
                }
                if !s.sending.key_noted {
                    return Err("write the key down and type it in first".into());
                }
                let same = |c: &CopyInfo| (&c.copy.share, &c.copy.to) == (&copy.share, &copy.to);
                let old = s.sending.copies.iter().position(same);
                let runs = old.map(|i| s.sending.copies.remove(i).runs);
                let words = format!("share {} is sent at {}", copy.share, copy.at);
                s.sending.copies.push(CopyInfo {
                    running: false,
                    next_in_days: (!copy.paused).then_some(1),
                    runs: runs.unwrap_or_default(),
                    copy,
                });
                s.sending.copies.sort_by_key(|c| c.copy.share.clone());
                done(words)
            }
            Request::ForgetMirrorCopy { share, to } => {
                s.sending
                    .copies
                    .retain(|c| (&c.copy.share, &c.copy.to) != (&share, &to));
                done(format!(
                    "share {share} is not sent any more: the copies there stay"
                ))
            }
            Request::SendMirrorCopy { share, to } => {
                let mut copies = s.sending.copies.iter_mut();
                let c = copies.find(|c| c.copy.share == share && c.copy.to == to);
                let c = c.ok_or("it is not sent there")?;
                c.runs.insert(
                    0,
                    Sent {
                        started: paritasd::notify::now(),
                        ended: paritasd::notify::now(),
                        ..sent(0, 0, Ended::Done, "nothing was new or changed")
                    },
                );
                done(format!("share {share} is being sent"))
            }
            Request::MirrorVersions { share, .. } => {
                let version = |share: &str, id: &str, time: &str, bytes, files| Version {
                    id: id.into(),
                    share: share.into(),
                    time: time.into(),
                    bytes,
                    files,
                    part: false,
                };
                let mut all = vec![
                    version(
                        "backup",
                        "7c5f0e5f",
                        "2026-12-24T02:00:07Z",
                        96_636_764_160,
                        18_240,
                    ),
                    version(
                        "media",
                        "1b9d6bcd",
                        "2026-12-23T03:30:05Z",
                        1_649_267_441_664,
                        5_210,
                    ),
                    version(
                        "backup",
                        "5e6f2d59",
                        "2026-12-22T02:00:06Z",
                        95_563_022_336,
                        18_102,
                    ),
                ];
                all.retain(|v| share.as_ref().is_none_or(|s| v.share == *s));
                Ok(json!(all))
            }
            Request::RestoreMirror { version, into, .. } => {
                if !shares.contains(&into) {
                    return Err(format!("there is no share {into}"));
                }
                done(format!(
                    "the files are being put in {into}/Restored {version}"
                ))
            }
            Request::SetMirrorReceiving { settings } => {
                if settings.enabled && !shares.contains(&settings.share) {
                    return Err("choose the share the copies are kept in".into());
                }
                s.receiving.running = settings.enabled;
                s.receiving.settings = settings;
                done(if s.receiving.running {
                    format!(
                        "copies are taken in, in the share {}",
                        s.receiving.settings.share
                    )
                } else {
                    "no copies are taken in any more: those that are there stay".into()
                })
            }
            Request::InviteMirror {
                label,
                again,
                removes,
            } => {
                if label.trim().is_empty() {
                    return Err("give the other server a name of up to 64 characters".into());
                }
                s.invited += 1;
                let name = again.unwrap_or_else(|| format!("m{}", s.invited));
                s.receiving.senders.retain(|x| x.name != name);
                s.receiving.senders.push(SenderInfo {
                    name: name.clone(),
                    label,
                    invited: paritasd::notify::now(),
                    used: false,
                    last: None,
                    removes,
                    alarm: false,
                });
                Ok(json!(format!("paritas-mirror-1.demo-{name}")))
            }
            Request::LetMirrorRemove { name, removes } => {
                let mut senders = s.receiving.senders.iter_mut();
                let x = senders.find(|x| x.name == name);
                x.ok_or("there is no such server")?.removes = removes;
                done(if removes {
                    "it may remove its old copies, once a month".into()
                } else {
                    "all its copies stay".into()
                })
            }
            Request::EndMirror { name, .. } => {
                s.receiving.senders.retain(|x| x.name != name);
                done("it sends no more".into())
            }
            _ => Err("not a request about Mirror Backup".into()),
        }
    }
}
