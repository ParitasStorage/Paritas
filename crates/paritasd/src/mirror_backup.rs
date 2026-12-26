//! Mirror Backup: copies of shares on another Paritas server, encrypted here
//! (docs/adr/0006-mirror-backup.md).
//!
//! `restic` makes the copies, and `restic-rest-server` takes them in on the
//! other server, both from the release's optional package. This module has
//! what the two servers have to agree on:
//!
//! - The [`Invitation`] that the receiving server makes, and that someone
//!   carries to the sending one: where it is, the certificate it answers with,
//!   and a login of its own that opens one folder there and nothing else.
//! - The [`Key`], made on the sending server, that the copies are encrypted
//!   with. The receiving server never has it. It is written so that a person
//!   can copy it from paper: without it, the copies are worth nothing.
//! - What `restic` is asked for, and what it says ([`Said`]).

#[cfg(target_os = "linux")]
mod finding;
mod parts;
pub mod receiving;
#[cfg(target_os = "linux")]
mod running;
pub mod sending;

use crate::snapshots::Keep;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The package with both programs.
pub const PACKAGE: &str = "restic";

/// The port copies are taken in on.
pub const PORT: u16 = 8480;

/// What each invitation begins with, with the version of what follows.
const MARK: &str = "paritas-mirror-1.";

/// The longest text that is looked at as an invitation.
const LONGEST: usize = 4096;

/// How an invitation is refused that is none, or was not copied whole.
const NOT_WHOLE: &str = "this is not a whole invitation: copy all of it, from \
     \"paritas-mirror\" to its end";

/// So many random bytes.
fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::fill(&mut b).expect("operating system random number generator failed");
    b
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a sending server needs to reach the one that takes its copies in.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitation {
    /// What the receiving server is called, for people.
    pub server: String,
    /// Where it may be reached, in the order to try: addresses or names.
    pub addresses: Vec<String>,
    /// The port there.
    pub port: u16,
    /// Its certificate (DER, in base64): it answers with this one or is not
    /// it. The whole of it, so that nothing has to be fetched and believed.
    pub certificate: String,
    /// The login, which is the folder's name there too.
    pub name: String,
    /// Its password, made here at random and used for nothing else.
    pub password: String,
}

/// Without the password, so that it gets into no log.
impl std::fmt::Debug for Invitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invitation")
            .field("server", &self.server)
            .field("addresses", &self.addresses)
            .field("port", &self.port)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Invitation {
    /// One with a new login. `certificate` is the receiving server's, as DER.
    pub fn new(server: &str, addresses: Vec<String>, port: u16, certificate: &[u8]) -> Invitation {
        Invitation {
            server: server.to_string(),
            addresses,
            port,
            certificate: STANDARD.encode(certificate),
            name: format!("m{}", hex(&random::<8>())),
            password: URL_SAFE_NO_PAD.encode(random::<24>()),
        }
    }

    /// The text that is carried over.
    pub fn text(&self) -> String {
        let mut bytes = serde_json::to_vec(self).expect("serialises");
        let sum = sha256(&bytes);
        bytes.extend(&sum[..4]);
        format!("{MARK}{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    /// Reads what someone pasted, also if a mail broke it into lines.
    pub fn read(text: &str) -> Result<Invitation, String> {
        let not_whole = || NOT_WHOLE.to_string();
        if text.len() > LONGEST {
            return Err(not_whole());
        }
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let Some(rest) = text.strip_prefix(MARK) else {
            return Err(if text.starts_with("paritas-mirror-") {
                "this invitation is from a newer Paritas: update this server first".into()
            } else {
                not_whole()
            });
        };
        let bytes = URL_SAFE_NO_PAD.decode(rest).map_err(|_| not_whole())?;
        let (json, sum) = bytes
            .split_at_checked(bytes.len().saturating_sub(4))
            .ok_or_else(not_whole)?;
        if sum != &sha256(json)[..4] {
            return Err(not_whole());
        }
        let given: Invitation = serde_json::from_slice(json).map_err(|_| not_whole())?;
        given.check()?;
        Ok(given)
    }

    /// Whoever made it: what is in it goes into addresses, file names and
    /// the arguments of programs.
    fn check(&self) -> Result<(), String> {
        let word = |s: &str, more: &str, most: usize| {
            (1..=most).contains(&s.len())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
        };
        let ok = self.server.chars().count() <= 64
            && !self.server.chars().any(char::is_control)
            && (1..=16).contains(&self.addresses.len())
            && self
                .addresses
                .iter()
                .all(|a| word(a, ".-:", 253) && !a.starts_with('-'))
            && self.port != 0
            && self.certificate_pem().is_some()
            && word(&self.name, "", 32)
            && word(&self.password, "-_", 64)
            && self.password.len() >= 20;
        ok.then_some(())
            .ok_or_else(|| "this invitation has something in it that cannot be right".into())
    }

    /// Its line in the list of logins of `restic-rest-server`, which knows
    /// bcrypt and SHA-1. SHA-1 is enough for this: the password is 24 random
    /// bytes, which nobody can guess, whatever the list tells of them.
    pub fn login(&self) -> String {
        let sum = ring::digest::digest(
            &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
            self.password.as_bytes(),
        );
        format!("{}:{{SHA}}{}\n", self.name, STANDARD.encode(sum))
    }

    /// The certificate as restic reads it, if it is one.
    pub fn certificate_pem(&self) -> Option<String> {
        use x509_parser::prelude::FromDer;
        let der = STANDARD.decode(&self.certificate).ok()?;
        let (rest, _) = x509_parser::certificate::X509Certificate::from_der(&der).ok()?;
        if !rest.is_empty() {
            return None;
        }
        // Written anew, in lines: nothing else that was in it gets on.
        let text = STANDARD.encode(der);
        let lines: Vec<&str> = text
            .as_bytes()
            .chunks(64)
            .map(|l| std::str::from_utf8(l).expect("ASCII"))
            .collect();
        Some(format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            lines.join("\n")
        ))
    }
}

/// The key that copies are encrypted with: 128 random bits, and 12 that tell
/// a mistyped one, as seven groups of four letters and digits. It is what
/// restic is given as the password, so that any restic opens the copies with
/// what is on the paper.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

/// Crockford's alphabet: no I, L, O or U, which are read as others.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

impl Key {
    /// A new one.
    pub fn new() -> Key {
        Key::of(random())
    }

    fn of(secret: [u8; 16]) -> Key {
        let sum = sha256(&secret);
        let check = u128::from(sum[0]) << 4 | u128::from(sum[1] >> 4);
        // 140 bits: the secret, and the check behind it.
        let secret = u128::from_be_bytes(secret);
        let digit = |i: u32| -> u8 {
            let from_end = 5 * (27 - i);
            let bits = if from_end >= 12 {
                secret >> (from_end - 12)
            } else {
                // The last ones have some of the check, or all.
                secret << (12 - from_end) | check >> from_end
            };
            LETTERS[(bits & 31) as usize]
        };
        let digits: Vec<u8> = (0..28).map(digit).collect();
        let groups: Vec<&str> = digits
            .chunks(4)
            .map(|g| std::str::from_utf8(g).expect("ASCII"))
            .collect();
        Key(groups.join("-"))
    }

    /// As it is shown, and given to restic.
    pub fn text(&self) -> &str {
        &self.0
    }

    /// Reads one that was typed in: in any case, with or without the lines
    /// between the groups, and with the letters that look like digits.
    pub fn read(text: &str) -> Result<Key, String> {
        let mut digits = Vec::new();
        for c in text
            .chars()
            .filter(|c| !c.is_whitespace() && !"-–—".contains(*c))
        {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let digit = LETTERS.iter().position(|l| char::from(*l) == c);
            digits.push(digit.ok_or_else(|| format!("there is no \"{c}\" in a key"))? as u128);
        }
        if digits.len() != 28 {
            return Err(format!(
                "a key has 28 letters and digits, and this has {}",
                digits.len()
            ));
        }
        // The first 25 are 125 bits; three more are in the next one.
        let head = digits[..25].iter().fold(0u128, |n, d| n << 5 | d);
        let secret = head << 3 | digits[25] >> 2;
        let key = Key::of(secret.to_be_bytes());
        let given: String = digits
            .iter()
            .map(|d| char::from(LETTERS[*d as usize]))
            .collect();
        if key.0.replace('-', "") != given {
            return Err("a letter or digit of the key is not right: compare them".into());
        }
        Ok(key)
    }
}

impl Default for Key {
    fn default() -> Key {
        Key::new()
    }
}

/// What `restic forget` is told to keep, by a share's rule for snapshots; none
/// if the rule keeps nothing, as everything would be removed then.
pub fn keeping(keep: &Keep) -> Option<Vec<String>> {
    let kinds = [
        ("hourly", keep.hourly),
        ("daily", keep.daily),
        ("weekly", keep.weekly),
        ("monthly", keep.monthly),
    ];
    keep.any().then(|| {
        kinds
            .iter()
            .filter(|(_, n)| *n > 0)
            .map(|(kind, n)| format!("--keep-{kind}={n}"))
            .collect()
    })
}

/// What a line of `restic backup --json` says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// How far it is: bytes done, and of how many as far as it knows.
    Progress {
        /// Looked at so far, whether they had to be sent or not.
        done: u64,
        /// All there are, as counted so far.
        total: u64,
    },
    /// It is done.
    Done {
        /// The version's name there.
        version: String,
        /// The bytes that were added there, compressed and encrypted.
        added: u64,
        /// The files in it.
        files: u64,
    },
    /// A file could not be read, or something else went wrong.
    Error(String),
}

/// Reads a line of restic's; none for what nobody needs to know.
pub fn said(line: &str) -> Option<Said> {
    let v: Value = serde_json::from_str(line).ok()?;
    let number = |k: &str| v[k].as_u64().unwrap_or(0);
    match v["message_type"].as_str()? {
        "status" => Some(Said::Progress {
            // The one of a copy, the other of what is restored.
            done: number("bytes_done").max(number("bytes_restored")),
            total: number("total_bytes"),
        }),
        "summary" if v["snapshot_id"].is_null() => Some(Said::Done {
            version: String::new(),
            added: number("bytes_restored"),
            files: number("files_restored"),
        }),
        "summary" => Some(Said::Done {
            version: v["snapshot_id"].as_str()?.to_string(),
            added: v["data_added_packed"]
                .as_u64()
                .unwrap_or_else(|| number("data_added")),
            files: number("total_files_processed"),
        }),
        "error" => {
            let what = v["error"]["message"].as_str().or(v["error"].as_str());
            let item = v["item"].as_str().unwrap_or_default();
            let what = what.unwrap_or("unknown error");
            Some(Said::Error(if item.is_empty() {
                what.to_string()
            } else {
                format!("{item}: {what}")
            }))
        }
        "exit_error" => Some(Said::Error(
            v["message"]
                .as_str()
                .unwrap_or("unknown error")
                .trim()
                .to_string(),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn invitation() -> Invitation {
        let (pem, _) = receiving::make_certificate().unwrap();
        Invitation::new(
            "attic",
            vec!["192.0.2.7".into(), "fd00::7".into(), "attic.example".into()],
            PORT,
            &receiving::der(&pem).unwrap(),
        )
    }

    #[test]
    fn an_invitation_is_carried_over() {
        let made = invitation();
        let text = made.text();
        assert_eq!(Invitation::read(&text), Ok(made.clone()));
        // In a mail that breaks lines, with a space at the end.
        let lines: Vec<String> = text
            .as_bytes()
            .chunks(60)
            .map(|c| String::from_utf8(c.to_vec()).unwrap())
            .collect();
        assert_eq!(
            Invitation::read(&(lines.join("\r\n") + " ")),
            Ok(made.clone())
        );
        // The certificate is the same one after it.
        let pem = made.certificate_pem().unwrap();
        let there = STANDARD.encode(receiving::der(&pem).unwrap());
        assert_eq!(there, made.certificate);
        // Each has a login of its own, and does not tell it to a log.
        let other = invitation();
        assert!(other.name != made.name && other.password != made.password);
        assert!(!format!("{made:?}").contains(&made.password));
    }

    #[test]
    fn half_an_invitation_is_refused() {
        let text = invitation().text();
        for wrong in ["", "hello", MARK, &text[..text.len() - 1], &text[5..]] {
            assert_eq!(Invitation::read(wrong), Err(NOT_WHOLE.into()), "{wrong}");
        }
        for at in (MARK.len()..text.len()).step_by(7) {
            let mut changed = text.clone().into_bytes();
            changed[at] = if changed[at] == b'A' { b'B' } else { b'A' };
            assert!(Invitation::read(std::str::from_utf8(&changed).unwrap()).is_err());
        }
        let newer = text.replace("mirror-1.", "mirror-2.");
        assert!(
            Invitation::read(&newer)
                .unwrap_err()
                .contains("newer Paritas")
        );
        assert!(Invitation::read(&"a".repeat(LONGEST + 1)).is_err());
    }

    #[test]
    fn what_a_stranger_put_in_an_invitation_is_checked() {
        let with = |change: fn(&mut Invitation)| {
            let mut i = invitation();
            change(&mut i);
            Invitation::read(&i.text())
        };
        assert!(with(|_| ()).is_ok());
        assert!(with(|i| i.name = "../../etc".into()).is_err());
        assert!(with(|i| i.name = String::new()).is_err());
        assert!(with(|i| i.password = "a:b".into()).is_err());
        assert!(with(|i| i.password = "short".into()).is_err());
        assert!(with(|i| i.addresses = vec!["-oProxyCommand=x".into()]).is_err());
        assert!(with(|i| i.addresses = vec!["a.example/x?y@z".into()]).is_err());
        assert!(with(|i| i.addresses.clear()).is_err());
        assert!(with(|i| i.certificate = "00".into()).is_err());
        assert!(with(|i| i.certificate.insert_str(0, "AAAA")).is_err());
        assert!(with(|i| i.port = 0).is_err());
        assert!(with(|i| i.server = "a\nb".into()).is_err());
    }

    #[test]
    fn the_login_is_one_the_receiver_knows() {
        let mut i = invitation();
        (i.name, i.password) = ("pair1".into(), "password".into());
        // As `htpasswd -s` writes it.
        assert_eq!(i.login(), "pair1:{SHA}W6ph5Mm5Pz8GgiULbPgzG37mj9g=\n");
    }

    #[test]
    fn a_key_is_copied_from_paper() {
        for _ in 0..200 {
            let key = Key::new();
            assert_eq!(key.text().len(), 34);
            assert_eq!(Key::read(key.text()), Ok(key.clone()));
            let sloppy = key
                .text()
                .to_lowercase()
                .replace('-', " ")
                .replace('0', "o");
            assert_eq!(Key::read(&sloppy.replace('1', "l")), Ok(key));
        }
        // It stays the same in every version: what is on paper has to be good.
        assert_eq!(
            Key::of([0; 16]).text(),
            "0000-0000-0000-0000-0000-0000-00VM"
        );
        assert_ne!(Key::new(), Key::new());
        assert_eq!(format!("{:?}", Key::new()), "Key(…)");
    }

    #[test]
    fn a_mistyped_key_is_told() {
        let key = Key::new().text().replace('-', "");
        let mut missed = 0;
        for at in 0..28 {
            for l in LETTERS {
                let mut other = key.clone().into_bytes();
                if other[at] == *l {
                    continue;
                }
                other[at] = *l;
                missed += usize::from(Key::read(std::str::from_utf8(&other).unwrap()).is_ok());
            }
        }
        // One in 4096 is not told, of 868 with one wrong letter.
        assert!(missed <= 4, "{missed}");
        assert!(Key::read(&key[1..]).unwrap_err().contains("this has 27"));
        assert!(Key::read("").is_err());
        assert!(Key::read("U").unwrap_err().contains("no \"U\""));
    }

    #[test]
    fn versions_are_kept_by_the_rule() {
        let keep = Keep {
            daily: 7,
            monthly: 12,
            ..Keep::default()
        };
        let args = keeping(&keep).unwrap();
        assert_eq!(args, ["--keep-daily=7", "--keep-monthly=12"]);
        assert_eq!(keeping(&Keep::default()), None);
    }

    #[test]
    fn what_restic_says() {
        let line = r#"{"message_type":"status","percent_done":0.5,"total_files":4,"total_bytes":200,"bytes_done":100}"#;
        let progress = Said::Progress {
            done: 100,
            total: 200,
        };
        assert_eq!(said(line), Some(progress));
        let line = r#"{"message_type":"summary","files_new":1,"data_added":900,"data_added_packed":500,"total_files_processed":7,"snapshot_id":"5e6f2d59"}"#;
        let done = Said::Done {
            version: "5e6f2d59".into(),
            added: 500,
            files: 7,
        };
        assert_eq!(said(line), Some(done));
        let line = r#"{"message_type":"error","error":{"message":"permission denied"},"during":"archival","item":"/share/a"}"#;
        assert_eq!(
            said(line),
            Some(Said::Error("/share/a: permission denied".into()))
        );
        let line = r#"{"message_type":"exit_error","code":1,"message":"Fatal: wrong password\n"}"#;
        assert_eq!(
            said(line),
            Some(Said::Error("Fatal: wrong password".into()))
        );
        let line = r#"{"message_type":"summary","total_files":3,"files_restored":3,"total_bytes":30,"bytes_restored":30}"#;
        let done = Said::Done {
            version: String::new(),
            added: 30,
            files: 3,
        };
        assert_eq!(said(line), Some(done));
        assert_eq!(said("not JSON"), None);
        assert_eq!(said(r#"{"message_type":"verbose_status"}"#), None);
    }
}
