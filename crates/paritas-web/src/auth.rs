//! Logging in to the web interface: the administrator's password, stored as
//! an argon2id hash, people with a name and a password of their own
//! ([`paritasd::web_users`]), and sessions kept in memory (restarting
//! `paritas web` logs everyone out). If it is turned on, logging in takes a code of an
//! authenticator app too ([`paritasd::totp`]), or one of the recovery codes
//! given then, each of which works once.

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use paritasd::web_users::{self, Role, WebUsers};

/// Where `paritas web-password` stores the password's hash by default.
pub const DEFAULT_PASSWORD_FILE: &str = "/etc/paritas/web-password";

/// The shortest password accepted.
pub const MIN_PASSWORD_LEN: usize = 8;

/// The letters and digits of a setup code: none that are mistaken for
/// another on a screen (0 and O, 1 and I).
const CODE_CHARS: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// How many of them a setup code has.
const CODE_LEN: usize = 8;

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

/// After this many wrong codes given with the right password, from anywhere,
/// within [`WRONG_CODES_WINDOW`], no login goes on: codes are short, and
/// someone who knows the password could try them from many addresses.
const MAX_WRONG_CODES: usize = 10;
const WRONG_CODES_WINDOW: Duration = Duration::from_secs(600);

/// How many recovery codes there are.
const RECOVERY_CODES: usize = 8;

/// What two-step login keeps, beside the password's file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TwoStep {
    /// The secret shared with the app.
    secret: String,
    /// The SHA-256 of each recovery code not used yet, in hex digits.
    recovery: Vec<String>,
}

/// Where two-step login is kept: beside the password's file.
pub fn two_step_file(password_file: &Path) -> PathBuf {
    password_file.with_extension("two-step")
}

impl TwoStep {
    /// The one in the file `path`: `None` if there is none, and an error if
    /// it cannot be read, so that the login is not weaker without a word.
    fn load(path: &Path) -> Result<Option<TwoStep>, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let mut lines = text.split_whitespace().map(String::from);
        let secret = lines.next().unwrap_or_default();
        if !paritasd::totp::is_secret(&secret) {
            return Err(format!(
                "{} is damaged: turn two-step login off with `paritas web-password \
                 --two-step-off`",
                path.display()
            ));
        }
        Ok(Some(TwoStep {
            secret,
            recovery: lines.collect(),
        }))
    }

    /// Its text: the secret, then the recovery codes' hashes, a line each.
    fn text(&self) -> String {
        [&self.secret]
            .into_iter()
            .chain(&self.recovery)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Turns two-step login off for the password in `password_file`: whether it
/// was on.
pub fn two_step_off(password_file: &Path) -> Result<bool, String> {
    let file = two_step_file(password_file);
    paritasd::record::remove(&file).map_err(|e| format!("{}: {e}", file.display()))
}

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

/// Why the demo's own login cannot be changed.
const DEMOS_OWN: &str = "the demo's login stays as it is";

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

/// Where the setup code is kept: beside the password's file.
pub fn setup_code_file(password_file: &Path) -> PathBuf {
    password_file.with_extension("code")
}

/// A new setup code, such as `K7QF-2MXP`.
fn new_setup_code() -> String {
    let mut bytes = [0u8; CODE_LEN];
    getrandom::fill(&mut bytes).expect("the system has randomness");
    let mut code: String = bytes
        .iter()
        .map(|b| char::from(CODE_CHARS[usize::from(b % 32)]))
        .collect();
    code.insert(CODE_LEN / 2, '-');
    code
}

/// A setup code as it is compared: however it was typed, in capitals or
/// not, with or without its dash.
fn plain_code(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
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
/// password there. The setup code, of no use from then on, is removed.
pub fn write_password_file(path: &Path, hash: &str) -> Result<(), String> {
    write_secret(path, hash)?;
    remove_setup_code(path);
    Ok(())
}

fn remove_setup_code(password_file: &Path) {
    let code = setup_code_file(password_file);
    if let Err(e) = paritasd::record::remove(&code) {
        eprintln!("{}: remove: {e}", code.display());
    }
}

/// Writes a line to `path`, readable by its owner only, whole or not at all.
fn write_secret(path: &Path, line: &str) -> Result<(), String> {
    // Not over settings a newer version wrote (see its module).
    paritasd::settings_format::check(Path::new(paritasd::system::STICK))?;
    paritasd::record::save(path, format!("{line}\n").as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// A random token, as 64 hex digits.
fn token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system has randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What is kept of a recovery code. It is random, unlike a password, so a
/// plain hash is enough.
fn recovery_hash(code: &str) -> String {
    paritasd::totp::sha256_hex(plain_code(code).as_bytes())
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
    /// Who logged in; `None`: the administrator, with the web password.
    who: Option<String>,
    /// The hash of the password it was logged in with: another password,
    /// set anywhere, ends it.
    hash: String,
    created: Instant,
    last_seen: Instant,
}

/// A live session, as a request finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// Its CSRF token.
    pub csrf: String,
    /// Whose it is; `None`: the administrator's, with the web password.
    pub who: Option<String>,
    /// What they may do, as it is set now.
    pub role: Role,
}

/// What a login is checked against.
struct Account {
    hash: String,
    role: Role,
    two_step: Option<TwoStep>,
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
    /// The password is right, and a code is needed too.
    CodeNeeded,
    /// The password is right, the code is not.
    WrongCode,
}

/// The second step of a login.
#[derive(Clone, Copy, Debug)]
enum Code<'a> {
    /// The code given, if one was.
    Given(Option<&'a str>),
    /// None is asked for: someone logged in shows that they know the
    /// password.
    NotAsked,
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
    /// Held while the first password is set, so two cannot race. The setup
    /// code, if its file could not be written.
    setting_up: Mutex<Option<String>>,
    /// How long a session lasts without a request; `None`: until the
    /// server restarts (and no [`LIFETIME`] either).
    idle: Mutex<Option<Duration>>,
    /// The step of the last code used, for each login: none works twice.
    last_step: Mutex<HashMap<Option<String>, u64>>,
    /// When wrong codes were given with the right password, for each login:
    /// nobody can lock another out.
    wrong_codes: Mutex<HashMap<Option<String>, VecDeque<Instant>>>,
    /// The people with a login of their own, without a file to keep them in
    /// (the demo).
    kept: Mutex<WebUsers>,
}

impl Auth {
    /// Logins checked against `source`.
    pub fn new(source: PasswordSource) -> Auth {
        Auth {
            source,
            sessions: Mutex::new(HashMap::new()),
            failures: Mutex::new(VecDeque::new()),
            checking: Mutex::new(()),
            setting_up: Mutex::new(None),
            idle: Mutex::new(Some(IDLE)),
            last_step: Mutex::default(),
            wrong_codes: Mutex::default(),
            kept: Mutex::default(),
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

    /// The people with a login of their own, as they are kept now.
    fn people(&self) -> Result<WebUsers, String> {
        match &self.source {
            PasswordSource::File(path) => WebUsers::load(&web_users::file_beside(path)),
            PasswordSource::Fixed(_) => Ok(self.kept.lock().unwrap().clone()),
        }
    }

    /// Changes them; not at all if `change` fails.
    fn change_people<T>(
        &self,
        change: impl FnOnce(&mut WebUsers) -> Result<T, String>,
    ) -> Result<T, String> {
        match &self.source {
            PasswordSource::File(path) => web_users::change(&web_users::file_beside(path), change),
            PasswordSource::Fixed(_) => {
                let mut kept = self.kept.lock().unwrap();
                let mut all = kept.clone();
                let result = change(&mut all)?;
                *kept = all;
                Ok(result)
            }
        }
    }

    /// What `who` logs in with, as it is kept now; `None` if they have no
    /// login (any more). `codes`: with their second step, which an error in
    /// reading it does not leave out.
    fn account(&self, who: Option<&str>, codes: bool) -> Result<Option<Account>, String> {
        let Some(name) = who else {
            let Some(hash) = self.hash()? else {
                return Ok(None);
            };
            return Ok(Some(Account {
                hash,
                role: Role::Administrator,
                two_step: if codes { self.two_step_kept()? } else { None },
            }));
        };
        Ok(self.people()?.get(name).map(|u| Account {
            hash: u.hash.clone(),
            role: u.role,
            two_step: u.secret.clone().map(|secret| TwoStep {
                secret,
                recovery: u.recovery.clone(),
            }),
        }))
    }

    /// Refuses changing the login of the demo itself, which stays as it is
    /// told on the page.
    fn not_the_demos_own(&self, who: Option<&str>) -> Result<(), String> {
        if who.is_none() && matches!(self.source, PasswordSource::Fixed(_)) {
            return Err(DEMOS_OWN.into());
        }
        Ok(())
    }

    /// Whose session `session` is.
    fn who_of(&self, session: &str) -> Result<Option<String>, String> {
        self.sessions
            .lock()
            .unwrap()
            .get(session)
            .map(|s| s.who.clone())
            .ok_or_else(|| "log in again".into())
    }

    /// Keeps `two_step` for `who`.
    fn keep_two_step(&self, who: Option<&str>, two_step: Option<&TwoStep>) -> Result<(), String> {
        let Some(name) = who else {
            let PasswordSource::File(path) = &self.source else {
                return Err(DEMOS_OWN.into());
            };
            return match two_step {
                Some(kept) => write_secret(&two_step_file(path), &kept.text()),
                None => two_step_off(path).map(|_| ()),
            };
        };
        self.change_people(|all| {
            let user = all.get_mut(name).ok_or("log in again")?;
            user.secret = two_step.map(|t| t.secret.clone());
            user.recovery = two_step.map_or(Vec::new(), |t| t.recovery.clone());
            Ok(())
        })
    }

    /// The people with a login of their own.
    pub fn users(&self) -> Result<Vec<web_users::WebUserInfo>, String> {
        self.people().map(|all| all.infos())
    }

    /// Gives `name` a login with `role`, and `password` if one is given; they
    /// are logged out where they were.
    pub fn set_user(&self, name: &str, role: Role, password: Option<&str>) -> Result<(), String> {
        let hash = match password {
            Some(p) => {
                check_new_password(p)?;
                Some(hash_password(p)?)
            }
            None => None,
        };
        self.change_people(|all| all.put(name, role, hash))?;
        self.end_sessions_of(name);
        Ok(())
    }

    /// Takes `name`'s login away: whether they had one.
    pub fn forget_user(&self, name: &str) -> Result<bool, String> {
        let had = match &self.source {
            PasswordSource::File(path) => web_users::forget(&web_users::file_beside(path), name)?,
            PasswordSource::Fixed(_) => self.change_people(|all| Ok(all.remove(name)))?,
        };
        self.end_sessions_of(name);
        Ok(had)
    }

    fn end_sessions_of(&self, name: &str) {
        self.sessions
            .lock()
            .unwrap()
            .retain(|_, s| s.who.as_deref() != Some(name));
    }

    /// Whether a password has been set.
    pub fn password_set(&self) -> Result<bool, String> {
        self.hash().map(|h| h.is_some())
    }

    /// The code asked for with the first password, made if there is none
    /// yet: whoever can read it (on the server's screen, or its stick) has
    /// the server at hand, which others on its network do not. `None` once
    /// a password is set.
    pub fn setup_code(&self) -> Result<Option<String>, String> {
        self.setup_code_with(&mut self.setting_up.lock().unwrap())
    }

    fn setup_code_with(&self, kept: &mut Option<String>) -> Result<Option<String>, String> {
        let PasswordSource::File(path) = &self.source else {
            return Ok(None);
        };
        if self.hash()?.is_some() {
            *kept = None;
            remove_setup_code(path);
            return Ok(None);
        }
        let file = setup_code_file(path);
        if let Ok(code) = std::fs::read_to_string(&file)
            && plain_code(&code).len() >= CODE_LEN
        {
            return Ok(Some(code.trim().to_owned()));
        }
        if let Some(code) = kept {
            return Ok(Some(code.clone()));
        }
        let code = new_setup_code();
        if let Err(why) = write_secret(&file, &code) {
            eprintln!("the setup code is not kept: {why}");
            *kept = Some(code.clone());
        }
        Ok(Some(code))
    }

    /// Sets the first password, while none is set, for someone at `from`
    /// who gives the setup `code`, and logs in with it. `None` if a
    /// password is already set. A wrong code counts as a failed login.
    pub fn set_first_password(
        &self,
        from: Option<std::net::IpAddr>,
        code: &str,
        password: &str,
    ) -> Result<Option<Login>, String> {
        let PasswordSource::File(path) = &self.source else {
            return Ok(None);
        };
        check_new_password(password)?;
        let mut kept = self.setting_up.lock().unwrap();
        let Some(right) = self.setup_code_with(&mut kept)? else {
            return Ok(None);
        };
        {
            let _checking = self.checking.lock().unwrap();
            let (now, source) = (Instant::now(), source_of(from));
            if self.too_many(now, source) {
                return Ok(Some(Login::TooMany));
            }
            if !same(&plain_code(code), &plain_code(&right)) {
                self.failures.lock().unwrap().push_back((now, source));
                return Ok(Some(Login::Wrong));
            }
        }
        // One left of a password that is gone would lock everyone out.
        two_step_off(path)?;
        write_password_file(path, &hash_password(password)?)?;
        *kept = None;
        self.login_from(from, password, None).map(Some)
    }

    /// Whether logins from `source` are refused for now (see
    /// [`MAX_FAILURES`]).
    fn too_many(&self, now: Instant, source: Option<[u8; 8]>) -> bool {
        let mut failures = self.failures.lock().unwrap();
        while failures
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > FAILURE_WINDOW)
        {
            failures.pop_front();
        }
        let mine = failures.iter().filter(|(_, s)| *s == source).count();
        mine >= MAX_FAILURES || (mine > 0 && failures.len() >= MAX_FAILURES_ALL)
    }

    /// Tries to log in, from an unknown address.
    pub fn login(&self, password: &str) -> Result<Login, String> {
        self.login_from(None, password, None)
    }

    /// Tries to log in from `from`, with the `code` of the second step if one
    /// was given.
    pub fn login_from(
        &self,
        from: Option<std::net::IpAddr>,
        password: &str,
        code: Option<&str>,
    ) -> Result<Login, String> {
        self.login_as(from, None, password, code)
    }

    /// The same for the person named `who`, or the administrator (`None`).
    pub fn login_as(
        &self,
        from: Option<std::net::IpAddr>,
        who: Option<&str>,
        password: &str,
        code: Option<&str>,
    ) -> Result<Login, String> {
        self.try_login(from, who, password, Code::Given(code))
    }

    /// Whether whoever has the session `session`, at `from`, knows its
    /// `password`: a wrong one counts as a failed login.
    pub fn knows_password(
        &self,
        session: &str,
        from: Option<std::net::IpAddr>,
        password: &str,
    ) -> Result<Login, String> {
        let who = self.who_of(session)?;
        let r = self.try_login(from, who.as_deref(), password, Code::NotAsked)?;
        if let Login::Ok { session, .. } = &r {
            self.logout(session);
        }
        Ok(r)
    }

    /// Whether two-step login is on for whoever has the session `session`.
    pub fn two_step_of(&self, session: &str) -> Result<bool, String> {
        let who = self.who_of(session)?;
        let account = self.account(who.as_deref(), true)?;
        Ok(account.is_some_and(|a| a.two_step.is_some()))
    }

    /// Whether two-step login is on for the administrator.
    pub fn two_step(&self) -> Result<bool, String> {
        Ok(self.two_step_kept()?.is_some())
    }

    fn two_step_kept(&self) -> Result<Option<TwoStep>, String> {
        match &self.source {
            PasswordSource::File(path) => TwoStep::load(&two_step_file(path)),
            PasswordSource::Fixed(_) => Ok(None),
        }
    }

    /// Turns two-step login on, from session `session` of someone at `from`
    /// who gives the `password`, and a `code` their app made from `secret`:
    /// the recovery codes, to be kept somewhere. Every other session of theirs
    /// ends.
    pub fn two_step_on(
        &self,
        session: &str,
        from: Option<std::net::IpAddr>,
        password: &str,
        secret: &str,
        code: &str,
    ) -> Result<Result<Vec<String>, Login>, String> {
        if !paritasd::totp::is_secret(secret) {
            return Err("that is not a secret of this server's".into());
        }
        let who = self.who_of(session)?;
        self.not_the_demos_own(who.as_deref())?;
        let checked = match self.try_login(from, who.as_deref(), password, Code::NotAsked)? {
            Login::Ok { session, .. } => session,
            other => return Ok(Err(other)),
        };
        self.logout(&checked);
        let Some(step) = paritasd::totp::step_of(secret, code, unix_now(), None) else {
            return Ok(Err(Login::WrongCode));
        };
        let codes: Vec<String> = (0..RECOVERY_CODES).map(|_| new_setup_code()).collect();
        let kept = TwoStep {
            secret: secret.to_string(),
            recovery: codes.iter().map(|c| recovery_hash(c)).collect(),
        };
        self.keep_two_step(who.as_deref(), Some(&kept))?;
        self.last_step.lock().unwrap().insert(who.clone(), step);
        self.sessions
            .lock()
            .unwrap()
            .retain(|id, s| id == session || s.who != who);
        Ok(Ok(codes))
    }

    /// Turns two-step login off, for whoever has the session `session`, at
    /// `from`, and gives the `password`.
    pub fn two_step_end(
        &self,
        session: &str,
        from: Option<std::net::IpAddr>,
        password: &str,
    ) -> Result<Login, String> {
        let who = self.who_of(session)?;
        self.not_the_demos_own(who.as_deref())?;
        let r = self.try_login(from, who.as_deref(), password, Code::NotAsked)?;
        if let Login::Ok { session, .. } = &r {
            self.logout(session);
            self.keep_two_step(who.as_deref(), None)?;
        }
        Ok(r)
    }

    /// Whether `code` is the app's now, or a recovery code not used yet,
    /// which it then is.
    fn code_right(&self, who: Option<&str>, mut kept: TwoStep, code: &str) -> Result<bool, String> {
        let mut steps = self.last_step.lock().unwrap();
        let who_key = who.map(String::from);
        let last = steps.get(&who_key).copied();
        if let Some(step) = paritasd::totp::step_of(&kept.secret, code, unix_now(), last) {
            steps.insert(who_key, step);
            return Ok(true);
        }
        let hash = recovery_hash(code);
        let Some(at) = kept.recovery.iter().position(|r| same(r, &hash)) else {
            return Ok(false);
        };
        kept.recovery.remove(at);
        self.keep_two_step(who, Some(&kept))?;
        Ok(true)
    }

    fn try_login(
        &self,
        from: Option<std::net::IpAddr>,
        who: Option<&str>,
        password: &str,
        code: Code<'_>,
    ) -> Result<Login, String> {
        let _checking = self.checking.lock().unwrap();
        let now = Instant::now();
        let source = source_of(from);
        if self.too_many(now, source) {
            return Ok(Login::TooMany);
        }
        let Some(account) = self.account(who, matches!(code, Code::Given(_)))? else {
            if who.is_none() {
                return Ok(Login::NoPassword);
            }
            // As long as a wrong password takes, and the same answer: it does
            // not tell which names there are.
            hash_password(password)?;
            self.failures.lock().unwrap().push_back((now, source));
            return Ok(Login::Wrong);
        };
        let hash = account.hash;
        if !verify_password(&hash, password)? {
            self.failures.lock().unwrap().push_back((now, source));
            return Ok(Login::Wrong);
        }
        if let Code::Given(code) = code
            && let Some(kept) = account.two_step
        {
            let Some(code) = code.filter(|c| !c.trim().is_empty()) else {
                return Ok(Login::CodeNeeded);
            };
            let mut wrong = self.wrong_codes.lock().unwrap();
            let wrong = wrong.entry(who.map(String::from)).or_default();
            wrong.retain(|t| now.duration_since(*t) < WRONG_CODES_WINDOW);
            if wrong.len() >= MAX_WRONG_CODES {
                return Ok(Login::TooMany);
            }
            if !self.code_right(who, kept, code)? {
                wrong.push_back(now);
                self.failures.lock().unwrap().push_back((now, source));
                return Ok(Login::WrongCode);
            }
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
                who: who.map(String::from),
                hash,
                created: now,
                last_seen: now,
            },
        );
        Ok(Login::Ok { session, csrf })
    }

    /// The CSRF token of a live session, which this request keeps alive.
    pub fn session(&self, session: &str) -> Option<String> {
        self.session_seen(session, true).map(|s| s.csrf)
    }

    /// A live session, and whose it is; `used` (a person did something,
    /// rather than the page asking on its own) keeps it alive.
    pub fn session_seen(&self, session: &str, used: bool) -> Option<Seen> {
        let now = Instant::now();
        // Not known whether the password is still the same: refused, but
        // not ended.
        let who = self.who_of(session).ok()?;
        let account = self.account(who.as_deref(), false).ok()?;
        let mut sessions = self.sessions.lock().unwrap();
        match (sessions.get_mut(session), account) {
            (Some(s), Some(account)) if self.live(s, now) && account.hash == s.hash => {
                if used {
                    s.last_seen = now;
                }
                Some(Seen {
                    csrf: s.csrf.clone(),
                    who,
                    role: account.role,
                })
            }
            (Some(_), _) => {
                sessions.remove(session);
                None
            }
            (None, _) => None,
        }
    }

    /// Changes the password, from session `session` of someone at `from`
    /// who gives the `current` one: every other session of theirs ends. A wrong one
    /// counts as a failed login.
    pub fn change_password(
        &self,
        session: &str,
        from: Option<std::net::IpAddr>,
        current: &str,
        new: &str,
    ) -> Result<Login, String> {
        let who = self.who_of(session)?;
        self.not_the_demos_own(who.as_deref())?;
        check_new_password(new)?;
        let _setting_up = self.setting_up.lock().unwrap();
        let checked = match self.try_login(from, who.as_deref(), current, Code::NotAsked)? {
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
        match &who {
            None => match &self.source {
                PasswordSource::File(path) => write_password_file(path, &hash)?,
                PasswordSource::Fixed(_) => return Err(DEMOS_OWN.into()),
            },
            Some(name) => self.change_people(|all| {
                all.get_mut(name).ok_or("log in again")?.hash = hash.clone();
                Ok(())
            })?,
        }
        sessions.retain(|id, s| id == session || s.who != who);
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

    /// Two-step login: turned on with a code of the app, asked for from then
    /// on; codes work once, and guessing them is slow.
    #[test]
    fn two_steps() {
        use paritasd::totp;
        let path = std::env::temp_dir().join(format!("paritas-two-step-{}", std::process::id()));
        let _ = two_step_off(&path);
        write_password_file(&path, &hash_password("long enough").unwrap()).unwrap();
        let a = Auth::new(PasswordSource::File(path.clone()));
        let session = |l: Login| match l {
            Login::Ok { session, .. } => session,
            other => panic!("{other:?}"),
        };
        let mine = session(a.login("long enough").unwrap());
        let other = session(a.login("long enough").unwrap());
        // The code an app shows, by trying them all: slow, but it takes no
        // more of the module than is public.
        let secret = totp::new_secret().unwrap();
        let code_at = |now: u64| {
            let step = Some(now / totp::STEP);
            (0..1_000_000)
                .map(|n| format!("{n:06}"))
                .find(|c| totp::step_of(&secret, c, now, None) == step)
                .unwrap()
        };
        let now = unix_now();
        let right = code_at(now);
        let on = |password: &str, code: &str| a.two_step_on(&mine, None, password, &secret, code);
        assert_eq!(on("wrong", &right).unwrap(), Err(Login::Wrong));
        assert_eq!(on("long enough", "x").unwrap(), Err(Login::WrongCode));
        assert!(!a.two_step().unwrap());
        let codes = on("long enough", &right).unwrap().unwrap();
        assert!(a.two_step().unwrap() && codes.len() == RECOVERY_CODES);
        assert!(a.session(&mine).is_some() && a.session(&other).is_none());
        let kept = std::fs::read_to_string(two_step_file(&path)).unwrap();
        assert!(!codes.iter().any(|c| kept.contains(c.as_str())));

        assert_eq!(a.login("long enough").unwrap(), Login::CodeNeeded);
        assert_eq!(
            a.login("wrong").unwrap(),
            Login::Wrong,
            "says nothing of the code"
        );
        let with = |ip: u8, code: &str| {
            let from = std::net::Ipv4Addr::new(192, 0, 2, ip).into();
            a.login_from(Some(from), "long enough", Some(code)).unwrap()
        };
        assert_eq!(with(1, &right), Login::WrongCode, "used already");
        // The next one works, once.
        let next = code_at(now + totp::STEP);
        session(with(1, &next));
        assert_eq!(with(1, &next), Login::WrongCode);
        // A recovery code too, however it is typed, over a restart as well.
        session(with(1, &codes[0].to_lowercase().replace('-', " ")));
        let b = Auth::new(PasswordSource::File(path.clone()));
        let r = b.login_from(None, "long enough", Some(&codes[0])).unwrap();
        assert_eq!(r, Login::WrongCode, "used");
        session(b.login_from(None, "long enough", Some(&codes[1])).unwrap());
        // Changing the password asks for the password only.
        let r = a.change_password(&mine, None, "long enough", "another one");
        assert!(matches!(r, Ok(Login::Ok { .. })), "{r:?}");
        // Wrong codes from many addresses are too many too.
        let guess = |ip: u8, code: &str| {
            let from = std::net::Ipv4Addr::new(192, 0, 2, ip).into();
            a.login_from(Some(from), "another one", Some(code)).unwrap()
        };
        for ip in 10..10 + MAX_WRONG_CODES as u8 - 2 {
            assert_eq!(guess(ip, "nonsense"), Login::WrongCode, "{ip}");
        }
        assert_eq!(guess(99, &codes[2]), Login::TooMany);

        // Damaged, nobody gets in without a word; off, the password is enough.
        std::fs::write(two_step_file(&path), "what").unwrap();
        assert!(
            a.login("another one")
                .unwrap_err()
                .contains("--two-step-off")
        );
        assert_eq!(a.two_step_end(&mine, None, "wrong").unwrap(), Login::Wrong);
        session(a.two_step_end(&mine, None, "another one").unwrap());
        assert!(!two_step_off(&path).unwrap());
        session(a.login("another one").unwrap());
        std::fs::remove_file(&path).unwrap();
    }

    /// The first password takes the setup code, which goes once it is set.
    #[test]
    fn the_first_password_takes_the_code() {
        let path = std::env::temp_dir().join(format!("paritas-code-{}", std::process::id()));
        let file = setup_code_file(&path);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&file);
        let a = Auth::new(PasswordSource::File(path.clone()));
        let code = a.setup_code().unwrap().unwrap();
        assert_eq!(plain_code(&code).len(), CODE_LEN, "{code}");
        // Its copy has a name that is its own: a drive without settings is one
        // still.
        paritasd::record::remove(&file).unwrap();
        let mut tmp = file.clone().into_os_string();
        tmp.push(".tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        a.setup_code().unwrap().unwrap();
        assert!(!file.exists(), "it went through {tmp:?}");
        std::fs::remove_dir(&tmp).unwrap();
        *a.setting_up.lock().unwrap() = None;
        let code = a.setup_code().unwrap().unwrap();
        // The same one from then on, also after a restart.
        assert_eq!(a.setup_code().unwrap().as_ref(), Some(&code));
        let a = Auth::new(PasswordSource::File(path.clone()));
        assert_eq!(a.setup_code().unwrap().as_ref(), Some(&code));
        let (here, there) = ("192.0.2.7".parse().ok(), "192.0.2.8".parse().ok());
        assert!(a.set_first_password(here, &code, "short").is_err());
        for _ in 0..MAX_FAILURES {
            let r = a.set_first_password(here, "", "long enough").unwrap();
            assert_eq!(r, Some(Login::Wrong));
        }
        // Then not the right one either, from there.
        let r = a.set_first_password(here, &code, "long enough").unwrap();
        assert_eq!(r, Some(Login::TooMany));
        assert!(!a.password_set().unwrap());
        let typed = format!(" {} ", code.to_lowercase().replace('-', " "));
        let r = a.set_first_password(there, &typed, "long enough").unwrap();
        assert!(matches!(r, Some(Login::Ok { .. })), "{r:?}");
        assert!(!file.exists());
        assert_eq!(a.setup_code().unwrap(), None);
        let r = a.set_first_password(there, &code, "other one").unwrap();
        assert_eq!(r, None);
        assert!(matches!(a.login("long enough"), Ok(Login::Ok { .. })));
        // One left behind by a restored backup goes too.
        std::fs::write(&file, "ABCD-EFGH").unwrap();
        assert_eq!(a.setup_code().unwrap(), None);
        assert!(!file.exists());
        std::fs::remove_file(&path).unwrap();
    }

    /// Guesses sent all at once are no more than those sent in turn.
    #[test]
    fn guesses_at_once_are_counted() {
        let a = auth("hunter22");
        let from = Some("192.0.2.7".parse().unwrap());
        let wrong = std::thread::scope(|s| {
            let tries: Vec<_> = (0..24)
                .map(|_| s.spawn(|| a.login_from(from, "wrong", None).unwrap() == Login::Wrong))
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
            assert_eq!(
                a.login_from(ip("10.0.0.9"), "nope", None).unwrap(),
                Login::Wrong
            );
        }
        assert_eq!(
            a.login_from(ip("10.0.0.9"), "hunter22", None).unwrap(),
            Login::TooMany
        );
        assert_eq!(
            a.login_from(ip("::ffff:10.0.0.9"), "hunter22", None)
                .unwrap(),
            Login::TooMany,
            "the same address, mapped"
        );
        // Another address is not shut out by it.
        assert!(matches!(
            a.login_from(ip("10.0.0.7"), "hunter22", None).unwrap(),
            Login::Ok { .. }
        ));
        // An IPv6 address counts with its /64.
        for i in 0..MAX_FAILURES {
            let addr = format!("2001:db8:1:2::{i:x}");
            assert_eq!(a.login_from(ip(&addr), "nope", None).unwrap(), Login::Wrong);
        }
        assert_eq!(
            a.login_from(ip("2001:db8:1:2::99"), "hunter22", None)
                .unwrap(),
            Login::TooMany
        );
        assert!(matches!(
            a.login_from(ip("2001:db8:1:3::1"), "hunter22", None)
                .unwrap(),
            Login::Ok { .. }
        ));
        // Many addresses failing at once: those that failed wait, others
        // still log in.
        for i in 0..MAX_FAILURES_ALL {
            let _ = a.login_from(ip(&format!("10.1.{}.{}", i / 200, i % 200)), "nope", None);
        }
        assert_eq!(
            a.login_from(ip("10.1.0.1"), "hunter22", None).unwrap(),
            Login::TooMany
        );
        assert!(matches!(
            a.login_from(ip("10.2.0.1"), "hunter22", None).unwrap(),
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
    fn the_demo_has_its_password() {
        let demo = Auth::new(PasswordSource::Fixed(hash_password("demo pass").unwrap()));
        assert_eq!(demo.setup_code().unwrap(), None);
        let r = demo.set_first_password(None, "", "new demo pass").unwrap();
        assert_eq!(r, None);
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
