//! Encryption in the demo: a passphrase can be chosen, and nothing is encrypted
//! with it, as the demo's disks have files already.

use crate::EncryptionDone;
use paritasd::crypt::{Act, EncryptionInfo, Secret};
use paritasd::mirror_backup::Key;
use std::sync::Mutex;

/// What the demo's server knows of its passphrase.
#[derive(Debug, Default)]
pub(crate) struct DemoEncryption {
    known: Mutex<Known>,
}

#[derive(Debug, Default)]
struct Known {
    prepared: Option<(Secret, Key)>,
    chosen: Option<(Secret, Key)>,
    alone: bool,
}

impl DemoEncryption {
    pub(crate) fn info(&self) -> EncryptionInfo {
        let known = self.known.lock().unwrap();
        let set_up = known.chosen.is_some();
        EncryptionInfo {
            set_up,
            unlocked: set_up,
            starts_alone: known.alone,
            ..EncryptionInfo::default()
        }
    }

    pub(crate) fn act(&self, act: Act) -> Result<EncryptionDone, String> {
        let mut known = self.known.lock().unwrap();
        let said = match act {
            Act::Suggest => return Ok(EncryptionDone::Said(paritasd::words::passphrase())),
            Act::Prepare { .. } if known.chosen.is_some() => {
                return Err("this server has a passphrase already".into());
            }
            Act::Prepare { passphrase } => {
                let good = passphrase.check();
                good.map_err(|e| format!("not a good passphrase: {e}"))?;
                let key = Key::new();
                let text = key.text().to_owned();
                known.prepared = Some((passphrase, key));
                return Ok(EncryptionDone::RecoveryKey(text));
            }
            Act::SetUp { recovery } => {
                let (_, key) = known.prepared.as_ref().ok_or("choose a passphrase first")?;
                if recovery.read_key()? != *key {
                    return Err("this is not the recovery key that was shown: compare them".into());
                }
                known.chosen = known.prepared.take();
                "the server has a passphrase now: disks can be formatted encrypted"
            }
            Act::Unlock { secret } => {
                let (passphrase, key) = known
                    .chosen
                    .as_ref()
                    .ok_or("nothing is encrypted on this server")?;
                let opens = [passphrase.clone(), Secret::of_key(key)];
                if !secret.as_typed().iter().any(|s| opens.contains(s)) {
                    return Err("this is neither the passphrase nor the recovery key".into());
                }
                "unlocked: disks can be formatted encrypted"
            }
            Act::Change { now, new } => {
                let chosen = known.chosen.as_mut();
                let (passphrase, key) = chosen.ok_or("nothing is encrypted on this server")?;
                let opens = [passphrase.clone(), Secret::of_key(key)];
                if !now.as_typed().iter().any(|s| opens.contains(s)) {
                    return Err("this is neither the passphrase nor the recovery key".into());
                }
                let good = new.check();
                good.map_err(|e| format!("not a good passphrase: {e}"))?;
                *passphrase = new;
                "the passphrase is changed, and the old one opens nothing any more"
            }
            Act::StartAlone { now, on } => {
                if known.chosen.as_ref().is_none_or(|(p, _)| *p != now) {
                    return Err("this is not the passphrase".into());
                }
                known.alone = on;
                match on {
                    true => "the server starts by itself from now on",
                    false => "the server waits for its passphrase at each start from now on",
                }
            }
            Act::RenewKey { now } => {
                let chosen = known.chosen.as_ref().filter(|(p, _)| *p == now);
                let (passphrase, _) = chosen.ok_or("this is not the passphrase")?;
                let (passphrase, key) = (passphrase.clone(), Key::new());
                let text = key.text().to_owned();
                known.prepared = Some((passphrase, key));
                return Ok(EncryptionDone::RecoveryKey(text));
            }
            Act::Convert { .. } | Act::GoOn | Act::EndConverting => {
                return Err("the demo encrypts nothing".into());
            }
            Act::RestoreHeader { .. } => return Err("its header is in order".into()),
        };
        Ok(EncryptionDone::Said(said.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_with_the_key_typed_in() {
        let demo = DemoEncryption::default();
        let passphrase = Secret::given("correct horse battery staple");
        let prepare = || {
            demo.act(Act::Prepare {
                passphrase: passphrase.clone(),
            })
        };
        let weak = Secret::given("short");
        assert!(demo.act(Act::Prepare { passphrase: weak }).is_err());
        let Ok(EncryptionDone::RecoveryKey(key)) = prepare() else {
            panic!("no key");
        };
        let wrong = Secret::given(Key::new().text());
        assert!(demo.act(Act::SetUp { recovery: wrong }).is_err());
        assert!(!demo.info().set_up);
        let typed = Secret::given(&key.to_lowercase().replace('-', " "));
        assert!(
            demo.act(Act::SetUp {
                recovery: typed.clone()
            })
            .is_ok()
        );
        assert!(demo.info().set_up && prepare().is_err());
        assert!(demo.act(Act::Unlock { secret: typed }).is_ok());
        assert!(demo.act(Act::Unlock { secret: passphrase }).is_ok());
    }
}
