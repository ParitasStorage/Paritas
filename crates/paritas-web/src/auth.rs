//! Logging in to the web interface: one administrator password, stored as
//! an argon2id hash, and sessions kept in memory (restarting `paritas web`
//! logs everyone out).

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where `paritas web-password` stores the password's hash by default.
pub const DEFAULT_PASSWORD_FILE: &str = "/etc/paritas/web-password";

/// The shortest password accepted.
pub const MIN_PASSWORD_LEN: usize = 8;

/// A session ends after this long without a request, at first (see
/// [`Auth::set_logout_after`]).
const IDLE: Duration = Duration::from_secs(paritasd::prefs::DEFAULT_LOGOUT_AFTER as u64 * 60);

/// A session ends this long after logging in, however active, unless
/// logging out is off.
const LIFETIME: Duration = Duration::from_secs(paritasd::prefs::LOGIN_HOURS as u64 * 60 * 60);

/// At most this many sessions; logging in beyond it ends the oldest.
const MAX_SESSIONS: usize = 64;

/// After this many failed logins from one address within
/// [`FAILURE_WINDOW`], further attempts from it are refused until the
/// window has passed. An IPv6 address counts with its /64 network, which
/// one machine may pick addresses from.
const MAX_FAILURES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);

/// After this many failed logins from anywhere within [`FAILURE_WINDOW`],
/// logins from addresses that failed are refused too: guessing from many
/// addresses at once stays slow, while one that has not failed can still
/// log in.
const MAX_FAILURES_ALL: usize = 30;

/// Where failed logins come from, as counted (see [`MAX_FAILURES`]).
fn source_of(ip: Option<std::net::IpAddr>) -> Option<[u8; 8]> {
    match ip? {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            Some([0, 0, 0, 4, o[0], o[1], o[2], o[3]])
        }
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => source_of(Some(v4.into())),
            None => Some(v6.octets()[..8].try_into().expect("8 bytes")),
        },
    }
}

/// Where the password comes from.
#[derive(Clone, Debug)]
pub enum PasswordSource {
    /// A file holding the hash, read at each login, so that a new password
    /// takes effect at once.
    File(PathBuf),
    /// A fixed hash (the demo).
    Fixed(String),
}

/// Hashes a password for storage.
pub fn hash_password(password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| format!("no randomness: {e}"))?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

/// Whether `password` matches `hash`.
pub fn verify_password(hash: &str, password: &str) -> Result<bool, String> {
    let parsed = PasswordHash::new(hash).map_err(|e| format!("bad password hash: {e}"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

/// Checks a new password against the rules.
pub fn check_new_password(password: &str) -> Result<(), String> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(format!(
            "the password must have at least {MIN_PASSWORD_LEN} characters"
        ));
    }
    Ok(())
}

/// Stores `hash` in `path`, readable by its owner only, replacing any
/// password there.
pub fn write_password_file(path: &Path, hash: &str) -> Result<(), String> {
    // Not over settings a newer version wrote (see its module).
    paritasd::settings_format::check(Path::new(paritasd::system::STICK))?;
    let fail = |what: &str, e: std::io::Error| format!("{}: {what}: {e}", path.display());
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| fail("create its directory", e))?;
    }
    let tmp = path.with_extension("new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    {
        use std::io::Write;
        let mut file = options.open(&tmp).map_err(|e| fail("create", e))?;
        writeln!(file, "{hash}").map_err(|e| fail("write", e))?;
        file.sync_all().map_err(|e| fail("write", e))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| fail("replace", e))
}

/// A random token, as 64 hex digits.
fn token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system has randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Compares two strings in time independent of where they differ.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

#[derive(Debug)]
struct Session {
    csrf: String,
    /// The hash of the password it was logged in with: another password,
    /// set anywhere, ends it.
    hash: String,
    created: Instant,
    last_seen: Instant,
}

/// The result of a login attempt.
#[derive(Debug, PartialEq, Eq)]
pub enum Login {
    /// Logged in: the session token (for the cookie) and its CSRF token.
    Ok { session: String, csrf: String },
    /// Wrong password.
    Wrong,
    /// Too many recent failures.
    TooMany,
    /// No password has been set.
    NoPassword,
}

/// The logins and sessions.
#[derive(Debug)]
pub struct Auth {
    source: PasswordSource,
    sessions: Mutex<HashMap<String, Session>>,
    /// Failed logins in the last [`FAILURE_WINDOW`], oldest first, and
    /// where from (`None`: unknown).
    failures: Mutex<VecDeque<(Instant, Option<[u8; 8]>)>>,
    /// Held while a password is checked: one at a time, so that guesses sent
    /// all at once are counted one by one, and take the memory of one.
    checking: Mutex<()>,
    /// Held while the first password is set, so two cannot race.
    setting_up: Mutex<()>,
    /// How long a session lasts without a request; `None`: until the
    /// server restarts (and no [`LIFETIME`] either).
    idle: Mutex<Option<Duration>>,
}

impl Auth {
    /// Logins checked against `source`.
    pub fn new(source: PasswordSource) -> Auth {
        Auth {
            source,
            sessions: Mutex::new(HashMap::new()),
            failures: Mutex::new(VecDeque::new()),
            checking: Mutex::new(()),
            setting_up: Mutex::new(()),
            idle: Mutex::new(Some(IDLE)),
        }
    }

    /// Ends sessions after `minutes` without a request, or never (0).
    pub fn set_logout_after(&self, minutes: u32) {
        *self.idle.lock().unwrap() =
            (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60));
    }

    fn live(&self, s: &Session, now: Instant) -> bool {
        match *self.idle.lock().unwrap() {
            Some(idle) => {
                now.duration_since(s.last_seen) < idle && now.duration_since(s.created) < LIFETIME
            }
            None => true,
        }
    }

    fn hash(&self) -> Result<Option<String>, String> {
        match &self.source {
            PasswordSource::Fixed(h) => Ok(Some(h.clone())),
            PasswordSource::File(path) => match std::fs::read_to_string(path) {
                Ok(s) if s.trim().is_empty() => Ok(None),
                Ok(s) => Ok(Some(s.trim().to_owned())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(format!("{}: {e}", path.display())),
            },
        }
    }

    /// Whether a password has been set.
    pub fn password_set(&self) -> Result<bool, String> {
        self.hash().map(|h| h.is_some())
    }

    /// Sets the first password, while none is set, and logs in with it.
    /// `None` if a password is already set.
    pub fn set_first_password(&self, password: &str) -> Result<Option<Login>, String> {
        let PasswordSource::File(path) = &self.source else {
            return Ok(None);
        };
        check_new_password(password)?;
        let _setting_up = self.setting_up.lock().unwrap();
        if self.hash()?.is_some() {
            return Ok(None);
        }
        write_password_file(path, &hash_password(password)?)?;
        self.login(password).map(Some)
    }

    /// Tries to log in, from an unknown address.
    pub fn login(&self, password: &str) -> Result<Login, String> {
        self.login_from(None, password)
    }

    /// Tries to log in from `from`.
    pub fn login_from(
        &self,
        from: Option<std::net::IpAddr>,
        password: &str,
    ) -> Result<Login, String> {
        let _checking = self.checking.lock().unwrap();
        let now = Instant::now();
        let source = source_of(from);
        {
            let mut failures = self.failures.lock().unwrap();
            while failures
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) > FAILURE_WINDOW)
            {
                failures.pop_front();
            }
            let mine = failures.iter().filter(|(_, s)| *s == source).count();
            if mine >= MAX_FAILURES || (mine > 0 && failures.len() >= MAX_FAILURES_ALL) {
                return Ok(Login::TooMany);
            }
        }
        let Some(hash) = self.hash()? else {
            return Ok(Login::NoPassword);
        };
        if !verify_password(&hash, password)? {
            self.failures.lock().unwrap().push_back((now, source));
            return Ok(Login::Wrong);
        }
        let (session, csrf) = (token(), token());
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| self.live(s, now));
        if sessions.len() >= MAX_SESSIONS {
            let oldest = sessions
                .iter()
                .min_by_key(|(_, s)| s.created)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                sessions.remove(&k);
            }
        }
        sessions.insert(
            session.clone(),
            Session {
                csrf: csrf.clone(),
                hash,
                created: now,
                last_seen: now,
            },
        );
        Ok(Login::Ok { session, csrf })
    }

    /// The CSRF token of a live session, which this request keeps alive.
    pub fn session(&self, session: &str) -> Option<String> {
        self.session_seen(session, true)
    }

    /// The CSRF token of a live session; `used` (a person did something,
    /// rather than the page asking on its own) keeps it alive.
    pub fn session_seen(&self, session: &str, used: bool) -> Option<String> {
        let now = Instant::now();
        // Not known whether the password is still the same: refused, but
        // not ended.
        let hash = self.hash().ok()?;
        let mut sessions = self.sessions.lock().unwrap();
        match sessions.get_mut(session) {
            Some(s) if self.live(s, now) && hash.as_ref() == Some(&s.hash) => {
                if used {
                    s.last_seen = now;
                }
                Some(s.csrf.clone())
            }
            Some(_) => {
                sessions.remove(session);
                None
            }
            None => None,
        }
    }

    /// Changes the password, from session `session` of someone at `from`
    /// who gives the `current` one: every other session ends. A wrong one
    /// counts as a failed login.
    pub fn change_password(
        &self,
        session: &str,
        from: Option<std::net::IpAddr>,
        current: &str,
        new: &str,
    ) -> Result<Login, String> {
        let PasswordSource::File(path) = &self.source else {
            return Err("the demo's password stays as it is".into());
        };
        check_new_password(new)?;
        let _setting_up = self.setting_up.lock().unwrap();
        let checked = match self.login_from(from, current)? {
            Login::Ok { session, .. } => session,
            other => return Ok(other),
        };
        // That login was only to check it.
        self.logout(&checked);
        let hash = hash_password(new)?;
        let mut sessions = self.sessions.lock().unwrap();
        if !sessions.contains_key(session) {
            return Err("log in again".into());
        }
        write_password_file(path, &hash)?;
        sessions.retain(|id, _| id == session);
        let csrf = sessions
            .get_mut(session)
            .map(|s| {
                s.hash = hash;
                s.csrf.clone()
            })
            .ok_or("log in again")?;
        Ok(Login::Ok {
            session: session.into(),
            csrf,
        })
    }

    /// Ends every session: how many there were.
    pub fn logout_all(&self) -> usize {
        let mut sessions = self.sessions.lock().unwrap();
        let count = sessions.len();
        sessions.clear();
        count
    }

    /// Ends a session.
    pub fn logout(&self, session: &str) {
        self.sessions.lock().unwrap().remove(session);
    }

    /// Ages a session, for tests.
    #[cfg(test)]
    fn age(&self, session: &str, idle: Duration, since_login: Duration) {
        let mut sessions = self.sessions.lock().unwrap();
        let s = sessions.get_mut(session).unwrap();
        s.last_seen -= idle;
        s.created -= since_login;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth(password: &str) -> Auth {
        Auth::new(PasswordSource::Fixed(hash_password(password).unwrap()))
    }

    #[test]
    fn hashing() {
        let h = hash_password("correct horse").unwrap();
        assert!(h.starts_with("$argon2id$"), "{h}");
        assert!(verify_password(&h, "correct horse").unwrap());
        assert!(!verify_password(&h, "correct horsE").unwrap());
        assert_ne!(h, hash_password("correct horse").unwrap(), "salted");
        assert!(verify_password("nonsense", "x").is_err());
        assert!(check_new_password("short").is_err());
        assert!(check_new_password("long enough").is_ok());
    }

    /// Guesses sent all at once are no more than those sent in turn.
    #[test]
    fn guesses_at_once_are_counted() {
        let a = auth("hunter22");
        let from = Some("192.0.2.7".parse().unwrap());
        let wrong = std::thread::scope(|s| {
            let tries: Vec<_> = (0..24)
                .map(|_| s.spawn(|| a.login_from(from, "wrong").unwrap() == Login::Wrong))
                .collect();
            tries
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|w| *w)
                .count()
        });
        assert_eq!(wrong, MAX_FAILURES);
    }

    #[test]
    fn sessions() {
        let a = auth("hunter22");
        assert_eq!(a.login("wrong").unwrap(), Login::Wrong);
        let Login::Ok { session, csrf } = a.login("hunter22").unwrap() else {
            panic!("login failed")
        };
        assert_eq!(session.len(), 64);
        assert_ne!(session, csrf);
        assert_eq!(a.session(&session), Some(csrf.clone()));
        assert_eq!(a.session("forged"), None);
        a.logout(&session);
        assert_eq!(a.session(&session), None);

        let Login::Ok { session, .. } = a.login("hunter22").unwrap() else {
            panic!()
        };
        a.age(&session, IDLE + Duration::from_secs(1), Duration::ZERO);
        assert_eq!(a.session(&session), None, "idle sessions end");
        let Login::Ok { session, .. } = a.login("hunter22").unwrap() else {
            panic!()
        };
        a.age(&session, Duration::ZERO, LIFETIME);
        assert_eq!(a.session(&session), None, "old sessions end");

        a.set_logout_after(5);
        let Login::Ok { session, .. } = a.login("hunter22").unwrap() else {
            panic!()
        };
        a.age(&session, Duration::from_secs(4 * 60), Duration::ZERO);
        assert!(a.session(&session).is_some(), "within the time set");
        a.age(&session, Duration::from_secs(6 * 60), Duration::ZERO);
        assert_eq!(a.session(&session), None, "after the time set");
        let Login::Ok { session, .. } = a.login("hunter22").unwrap() else {
            panic!()
        };
        a.age(&session, Duration::from_secs(4 * 60), Duration::ZERO);
        assert!(a.session_seen(&session, false).is_some());
        a.age(&session, Duration::from_secs(2 * 60), Duration::ZERO);
        assert_eq!(
            a.session_seen(&session, false),
            None,
            "asking on its own keeps no session alive"
        );
        a.set_logout_after(0);
        let Login::Ok { session, .. } = a.login("hunter22").unwrap() else {
            panic!()
        };
        a.age(&session, LIFETIME * 2, LIFETIME * 2);
        assert!(a.session(&session).is_some(), "never logged out");
    }

    #[test]
    fn failures_are_limited() {
        let a = auth("hunter22");
        for _ in 0..MAX_FAILURES {
            assert_eq!(a.login("nope").unwrap(), Login::Wrong);
        }
        assert_eq!(a.login("hunter22").unwrap(), Login::TooMany);
        // Once the window has passed, logins work again.
        for (t, _) in a.failures.lock().unwrap().iter_mut() {
            *t -= FAILURE_WINDOW + Duration::from_secs(1);
        }
        assert!(matches!(a.login("hunter22").unwrap(), Login::Ok { .. }));
    }

    #[test]
    fn failures_count_by_address() {
        let a = auth("hunter22");
        let ip = |s: &str| Some(s.parse::<std::net::IpAddr>().unwrap());
        for _ in 0..MAX_FAILURES {
            assert_eq!(a.login_from(ip("10.0.0.9"), "nope").unwrap(), Login::Wrong);
        }
        assert_eq!(
            a.login_from(ip("10.0.0.9"), "hunter22").unwrap(),
            Login::TooMany
        );
        assert_eq!(
            a.login_from(ip("::ffff:10.0.0.9"), "hunter22").unwrap(),
            Login::TooMany,
            "the same address, mapped"
        );
        // Another address is not shut out by it.
        assert!(matches!(
            a.login_from(ip("10.0.0.7"), "hunter22").unwrap(),
            Login::Ok { .. }
        ));
        // An IPv6 address counts with its /64.
        for i in 0..MAX_FAILURES {
            let addr = format!("2001:db8:1:2::{i:x}");
            assert_eq!(a.login_from(ip(&addr), "nope").unwrap(), Login::Wrong);
        }
        assert_eq!(
            a.login_from(ip("2001:db8:1:2::99"), "hunter22").unwrap(),
            Login::TooMany
        );
        assert!(matches!(
            a.login_from(ip("2001:db8:1:3::1"), "hunter22").unwrap(),
            Login::Ok { .. }
        ));
        // Many addresses failing at once: those that failed wait, others
        // still log in.
        for i in 0..MAX_FAILURES_ALL {
            let _ = a.login_from(ip(&format!("10.1.{}.{}", i / 200, i % 200)), "nope");
        }
        assert_eq!(
            a.login_from(ip("10.1.0.1"), "hunter22").unwrap(),
            Login::TooMany
        );
        assert!(matches!(
            a.login_from(ip("10.2.0.1"), "hunter22").unwrap(),
            Login::Ok { .. }
        ));
    }

    /// A new password ends the other sessions, however it was set.
    #[test]
    fn a_new_password_ends_sessions() {
        let dir = std::env::temp_dir().join(format!("paritas-web-change-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("web-password");
        write_password_file(&path, &hash_password("first pass").unwrap()).unwrap();
        let a = Auth::new(PasswordSource::File(path.clone()));
        let login = |password: &str| match a.login(password).unwrap() {
            Login::Ok { session, .. } => session,
            other => panic!("{other:?}"),
        };
        let (mine, other) = (login("first pass"), login("first pass"));
        let change = |current: &str, new: &str| a.change_password(&mine, None, current, new);
        assert_eq!(change("nope", "second pass").unwrap(), Login::Wrong);
        assert!(change("first pass", "short").is_err());
        assert!(a.session(&other).is_some(), "nothing changed");
        assert!(matches!(
            change("first pass", "second pass").unwrap(),
            Login::Ok { .. }
        ));
        assert!(a.session(&mine).is_some(), "the one that changed it stays");
        assert!(a.session(&other).is_none());
        assert_eq!(a.login("first pass").unwrap(), Login::Wrong);
        // From a shell, all end.
        write_password_file(&path, &hash_password("third pass").unwrap()).unwrap();
        assert!(a.session(&mine).is_none());
        let (x, y) = (login("third pass"), login("third pass"));
        assert_eq!(a.logout_all(), 2);
        assert!(a.session(&x).is_none() && a.session(&y).is_none());
        // Guessing the current one is as slow as logging in.
        let mine = login("third pass");
        while a
            .change_password(&mine, None, "guess", "fourth pass")
            .unwrap()
            == Login::Wrong
        {}
        assert_eq!(
            a.change_password(&mine, None, "third pass", "fourth pass")
                .unwrap(),
            Login::TooMany
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn first_password() {
        let dir = std::env::temp_dir().join(format!("paritas-first-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("web-password");
        let a = Auth::new(PasswordSource::File(path.clone()));
        assert!(a.set_first_password("short").is_err());
        assert!(!path.exists());
        assert!(matches!(
            a.set_first_password("first pass"),
            Ok(Some(Login::Ok { .. }))
        ));
        assert!(a.password_set().unwrap());
        // Only the first: once set, it is changed with the old one known.
        assert_eq!(a.set_first_password("other pass").unwrap(), None);
        assert!(matches!(a.login("first pass"), Ok(Login::Ok { .. })));
        let _ = std::fs::remove_dir_all(&dir);
        let demo = Auth::new(PasswordSource::Fixed(hash_password("demo pass").unwrap()));
        assert_eq!(demo.set_first_password("new demo pass").unwrap(), None);
    }

    #[test]
    fn password_file() {
        let dir = std::env::temp_dir().join(format!("paritas-pw-{}", std::process::id()));
        let path = dir.join("web-password");
        let a = Auth::new(PasswordSource::File(path.clone()));
        assert!(!a.password_set().unwrap());
        assert_eq!(a.login("anything").unwrap(), Login::NoPassword);
        write_password_file(&path, &hash_password("first pass").unwrap()).unwrap();
        assert!(a.password_set().unwrap());
        assert!(matches!(a.login("first pass").unwrap(), Login::Ok { .. }));
        // A new password takes effect without a restart.
        write_password_file(&path, &hash_password("second pass").unwrap()).unwrap();
        assert_eq!(a.login("first pass").unwrap(), Login::Wrong);
        assert!(matches!(a.login("second pass").unwrap(), Login::Ok { .. }));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn constant_time_compare() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
        assert!(!same("", "a"));
    }
}
