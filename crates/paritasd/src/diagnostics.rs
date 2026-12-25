//! The diagnostics report: what someone helping with a problem needs to
//! know about a server (versions, hardware, the array, its settings, the
//! recent logs) in one text file to attach to an issue on GitHub, with
//! personal and sensitive details taken out.
//!
//! Taking them out is done twice over:
//!
//! - **Settings and status** (JSON from the server) keep only strings under
//!   keys known to hold nothing personal ([`SAFE_KEYS`]: states, models,
//!   filesystems, errors…); every other string (names, serial numbers,
//!   addresses, paths, keys) becomes a placeholder such as `[name-1]`, the
//!   same one for the same value throughout the report. A field added
//!   later is hidden until it is listed as safe.
//! - **Free text** (logs, the kernel's messages, and the strings kept
//!   above) loses every value hidden from the JSON wherever it appears,
//!   and IP and MAC addresses, e-mail and web addresses, host names under
//!   common domains, UUIDs, serial numbers, passwords and tokens, file
//!   names below a share or disk, and home folders.

use crate::hardware::{self, Hardware, KernelLog};
use serde_json::Value;
use std::collections::HashMap;

/// Keys whose string values are kept (after the free-text pass).
pub const SAFE_KEYS: &[&str] = &[
    "allocation",
    "body",
    "booted_from",
    "cache",
    "class",
    "copies",
    "data_dir",
    "detail",
    "device",
    "disk",
    "error",
    "filesystem",
    "image",
    "newer",
    "installed",
    "kind",
    "level",
    "location",
    "mode",
    "model",
    "mount_error",
    "mount_point",
    "mover_at",
    "note",
    "outcome",
    "path",
    "policy",
    "ports",
    "previous",
    "problems",
    "role",
    "running",
    "security",
    // A compose service (`jellyfin`) or a notification service (`ntfy`).
    "service",
    "state",
    "status",
    "subject",
    "title",
    "tone",
    "transport",
    "unsupported",
    "version",
    "waiting_for",
    "warnings",
    "why",
];

/// Keys left out altogether (long lists that say nothing about a problem).
pub const DROPPED_KEYS: &[&str] = &["timezones", "variables"];

/// Values that are never personal, kept under any key and never hidden in
/// the text: words every server has.
const COMMON: &[&str] = &[
    "paritas",
    "root",
    "localhost",
    "cache",
    "parity",
    "docker",
    "auto",
    "none",
    "dhcp",
    "static",
    "ntfy",
    "gotify",
    "pushover",
    "telegram",
    "discord",
    "slack",
    "webhook",
    "email",
    "demo",
    "UTC",
];

/// Web hosts kept in addresses: the project's own and Debian's.
const KNOWN_HOSTS: &[&str] = &[
    "github.com",
    "githubusercontent.com",
    "debian.org",
    "docker.com",
    "docker.io",
    "example.com",
];

/// Top-level domains a host name is recognised by in free text.
const DOMAINS: &[&str] = &[
    "com",
    "net",
    "org",
    "io",
    "dev",
    "app",
    "me",
    "info",
    "biz",
    "co",
    "uk",
    "de",
    "fr",
    "nl",
    "eu",
    "ca",
    "au",
    "us",
    "ch",
    "se",
    "no",
    "dk",
    "fi",
    "it",
    "es",
    "be",
    "at",
    "pl",
    "jp",
    "nz",
    "xyz",
    "cloud",
    "online",
    "site",
    "tech",
    "home",
    "lan",
    "local",
    "internal",
    "localdomain",
    "arpa",
    "network",
    "box",
    "nas",
];

/// Words after which a value is a secret.
const SECRET_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "authorization",
    "private_key",
    "credentials",
];

/// Takes personal and sensitive details out of JSON and text, giving each
/// hidden value one placeholder throughout.
#[derive(Default)]
pub struct Redactor {
    /// Hidden values (as found) and their placeholders.
    tokens: HashMap<String, String>,
    /// The placeholders made in each category, to number the next.
    counts: HashMap<String, usize>,
    /// Hidden values to look for in text, longest first once sorted.
    known: Vec<(String, String)>,
    sorted: bool,
    /// Words someone asked to have hidden, wherever they appear.
    words: Vec<String>,
}

/// The placeholder category for a JSON key.
fn category(key: &str) -> &str {
    match key {
        "serial" | "wwn" | "serial_number" => "serial",
        "hostname" | "host" | "server" => "host",
        "users" | "user" | "read" | "write" | "username" | "owner" => "user",
        "uuid" | "array_uuid" => "uuid",
        "mac" => "mac",
        "address" | "addresses" | "gateway" | "dns" | "hosts" => "address",
        "ssh_keys" | "key" | "keys" => "key",
        "to" | "from" | "email" => "email",
        "url" => "url",
        "password" | "token" | "secret" => "secret",
        "" => "value",
        other => other,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// A member's name (`disk 1`, `parity Q`) or a device (`/dev/sdb`).
fn plainly_safe(s: &str) -> bool {
    if s.is_empty() || COMMON.iter().any(|c| c.eq_ignore_ascii_case(s)) {
        return true;
    }
    if let Some((word, n)) = s.split_once(' ')
        && matches!(word, "disk" | "parity")
        && !n.is_empty()
        && n.chars().all(|c| c.is_ascii_alphanumeric())
        && n.len() <= 3
    {
        return true;
    }
    // A time of day, such as the hours of parity checks: hidden, it would be
    // in every line of the logs from that minute, too.
    s.starts_with("/dev/") && !s.starts_with("/dev/disk/")
        || is_interface(s)
        || crate::cache::parse_time(s).is_ok()
}

/// A network interface's name as the kernel or udev gives it (`enp2s0`,
/// `eth0`, `br0`): a prefix, then a digit.
fn is_interface(s: &str) -> bool {
    [
        "enp", "eno", "ens", "enx", "eth", "wlp", "wlo", "wlan", "br", "bond", "docker", "veth",
        "vlan",
    ]
    .iter()
    .any(|p| {
        s.strip_prefix(p).is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_ascii_digit())
                && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
        })
    })
}

impl Redactor {
    /// A new redactor, with nothing hidden yet.
    pub fn new() -> Redactor {
        Redactor::default()
    }

    /// The placeholder for `value`, making one in `category` the first
    /// time; it is then hidden in text too (when long enough to look for).
    pub fn hide(&mut self, category: &str, value: &str) -> String {
        if let Some(t) = self.tokens.get(value) {
            return t.clone();
        }
        let n = self.counts.entry(category.to_owned()).or_insert(0);
        *n += 1;
        let token = format!("[{category}-{n}]");
        self.tokens.insert(value.to_owned(), token.clone());
        // Single characters and plain numbers would hide too much.
        if value.chars().count() >= 2 && !value.chars().all(|c| c.is_ascii_digit() || c == '.') {
            self.known.push((value.to_owned(), token.clone()));
            self.sorted = false;
        }
        token
    }

    /// Hides `value` (a name the report knows of) from text, unless it is a
    /// common word.
    pub fn know(&mut self, category: &str, value: &str) {
        let value = value.trim();
        if !value.is_empty() && !plainly_safe(value) {
            self.hide(category, value);
        }
    }

    /// Hides `word` wherever it appears in the finished report, also inside
    /// longer words, whatever it is.
    pub fn hide_word(&mut self, word: &str) {
        let word = word.trim();
        if word.chars().count() >= 2 && !self.words.iter().any(|w| w.eq_ignore_ascii_case(word)) {
            self.words.push(word.to_owned());
            self.words.sort_by_key(|w| std::cmp::Reverse(w.len()));
        }
    }

    /// `text` without the words of [`hide_word`](Self::hide_word).
    pub fn without_words(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for word in &self.words {
            let mut out = String::with_capacity(text.len());
            let mut rest = text.as_str();
            while let Some(i) = find_ascii_ci(rest, word) {
                out.push_str(&rest[..i]);
                out.push_str("[hidden]");
                rest = &rest[i + word.len()..];
            }
            out.push_str(rest);
            text = out;
        }
        text
    }

    /// The JSON with every string not under a [`SAFE_KEYS`] key hidden,
    /// and [`DROPPED_KEYS`] left out. Strings kept still need
    /// [`Redactor::text_json`] once every value is known.
    pub fn json(&mut self, value: &Value) -> Value {
        self.json_under("", value)
    }

    fn json_under(&mut self, key: &str, value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter(|(k, _)| !DROPPED_KEYS.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), self.json_under(k, v)))
                    .collect(),
            ),
            Value::Array(items) => {
                Value::Array(items.iter().map(|v| self.json_under(key, v)).collect())
            }
            Value::String(s) if SAFE_KEYS.contains(&key) || plainly_safe(s) => value.clone(),
            Value::String(s) => Value::String(self.hide(category(key), s)),
            other => other.clone(),
        }
    }

    /// Runs [`Redactor::text`] over every string in the JSON.
    pub fn text_json(&mut self, value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), self.text_json(v)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.text_json(v)).collect()),
            Value::String(s) if s.starts_with('[') && s.ends_with(']') => value.clone(),
            Value::String(s) => Value::String(self.text(s)),
            other => other.clone(),
        }
    }

    /// Free text with personal and sensitive details taken out.
    pub fn text(&mut self, text: &str) -> String {
        let mut t = self.known_values(text);
        t = secrets(&t);
        t = self.urls(&t);
        t = self.runs(
            &t,
            |c| c.is_ascii_alphanumeric() || "._%+-@".contains(c),
            Redactor::email,
        );
        t = serials(&t);
        t = paths(&t);
        t = below_placeholders(&t);
        t = self.runs(
            &t,
            |c| c.is_ascii_hexdigit() || ":.-".contains(c),
            Redactor::address,
        );
        t = self.runs(
            &t,
            |c| c.is_ascii_alphanumeric() || ".-".contains(c),
            Redactor::domain,
        );
        t = self.runs(
            &t,
            |c| c.is_ascii_alphanumeric() || "+/=_-".contains(c),
            |_, run| long_secret(run).then(|| "[secret]".to_owned()),
        );
        t
    }

    /// Replaces every value hidden so far, where it stands as a word.
    fn known_values(&mut self, text: &str) -> String {
        if !self.sorted {
            self.known
                .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
            self.sorted = true;
        }
        let mut t = text.to_owned();
        for (value, token) in &self.known {
            t = replace_words(&t, value, token);
        }
        t
    }

    /// Runs of characters in `class`, each replaced where `f` says so.
    fn runs(
        &mut self,
        text: &str,
        class: impl Fn(char) -> bool,
        f: impl Fn(&mut Redactor, &str) -> Option<String>,
    ) -> String {
        let mut out = String::with_capacity(text.len());
        let mut run_start: Option<usize> = None;
        let flush = |out: &mut String, me: &mut Redactor, run: &str| {
            // Punctuation ending a sentence is not part of an address.
            let core = run.trim_end_matches(['.', ':', '-']);
            match f(me, core) {
                Some(r) => {
                    out.push_str(&r);
                    out.push_str(&run[core.len()..]);
                }
                None => out.push_str(run),
            }
        };
        for (i, c) in text.char_indices() {
            if class(c) {
                run_start.get_or_insert(i);
            } else {
                if let Some(s) = run_start.take() {
                    flush(&mut out, self, &text[s..i]);
                }
                out.push(c);
            }
        }
        if let Some(s) = run_start {
            flush(&mut out, self, &text[s..]);
        }
        out
    }

    fn email(&mut self, run: &str) -> Option<String> {
        let (user, host) = run.split_once('@')?;
        // A systemd unit's instance (`getty` "at" `tty1.service`) is not an
        // address.
        const UNITS: [&str; 10] = [
            "service", "socket", "timer", "mount", "target", "slice", "scope", "path", "device",
            "swap",
        ];
        let tld = host.rsplit('.').next().unwrap_or("");
        let valid = !user.is_empty()
            && host.contains('.')
            && !host.contains('@')
            && !host.starts_with('.')
            && !UNITS.contains(&tld);
        (valid && !known_host(host)).then(|| self.hide("email", run))
    }

    fn address(&mut self, run: &str) -> Option<String> {
        if is_mac(run) {
            Some(self.hide("mac", run))
        } else if is_uuid(run) {
            Some(self.hide("uuid", run))
        } else if is_ipv4(run) {
            (!run.starts_with("127.") && run != "0.0.0.0").then(|| self.hide("ip", run))
        } else if is_ipv6(run) {
            (!matches!(run, "::" | "::1")).then(|| self.hide("ip", run))
        } else {
            None
        }
    }

    fn domain(&mut self, run: &str) -> Option<String> {
        let labels: Vec<&str> = run.split('.').collect();
        if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
            return None;
        }
        let tld = labels.last()?.to_ascii_lowercase();
        if !DOMAINS.contains(&tld.as_str()) || labels[0].starts_with('-') {
            return None;
        }
        if known_host(run) {
            return None;
        }
        Some(self.hide("host", run))
    }

    /// Web addresses: kept for the project's own hosts, else hidden whole
    /// (they carry tokens: webhooks, ntfy topics).
    fn urls(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        loop {
            let found = ["https://", "http://", "smtp://", "smtps://"]
                .iter()
                .filter_map(|s| find_ascii_ci(rest, s).map(|i| (i, s.len())))
                .min();
            let Some((start, scheme)) = found else {
                out.push_str(rest);
                return out;
            };
            out.push_str(&rest[..start]);
            let url_end = rest[start..]
                .find(|c: char| c.is_whitespace() || "\"'<>`)]},".contains(c))
                .map_or(rest.len(), |e| start + e);
            let url = rest[start..url_end].trim_end_matches(['.', ':', ';']);
            let host = url[scheme..]
                .split(['/', '?', '#'])
                .next()
                .unwrap_or("")
                .rsplit('@')
                .next()
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if known_host(&host) && !url.contains('@') {
                out.push_str(url);
            } else {
                let token = self.hide("url", url);
                out.push_str(&token);
            }
            rest = &rest[start + url.len()..];
        }
    }
}

/// One of [`KNOWN_HOSTS`], or under one.
fn known_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    KNOWN_HOSTS
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// `needle` in `haystack`, ignoring ASCII case: its byte offset.
fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// Replaces `value` with `token` wherever it stands as a word (not inside
/// a longer word), ignoring ASCII case.
fn replace_words(text: &str, value: &str, token: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut prev: Option<char> = None;
    while let Some(i) = find_ascii_ci(rest, value) {
        let before = rest[..i].chars().next_back().or(prev);
        let after = rest[i + value.len()..].chars().next();
        let first = value.chars().next().unwrap_or(' ');
        let last = value.chars().next_back().unwrap_or(' ');
        let bounded = (!is_word(first) || !before.is_some_and(is_word))
            && (!is_word(last) || !after.is_some_and(is_word));
        if bounded {
            out.push_str(&rest[..i]);
            out.push_str(token);
        } else {
            out.push_str(&rest[..i + value.len()]);
        }
        prev = rest[..i + value.len()].chars().next_back();
        rest = &rest[i + value.len()..];
    }
    out.push_str(rest);
    out
}

/// `password=…`, `token: …`, `Authorization: Bearer …`: the value hidden.
fn secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let found = SECRET_WORDS
            .iter()
            .filter_map(|w| find_ascii_ci(rest, w).map(|i| (i, w.len())))
            .min();
        let Some((i, len)) = found else {
            out.push_str(rest);
            return out;
        };
        let mut j = i + len;
        let bytes = rest.as_bytes();
        // The rest of the key (`password_file`, `tokens`), then spaces, then
        // `=` or `:`.
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
        while j < bytes.len() && bytes[j] == b' ' {
            j += 1;
        }
        if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
            j += 1;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'"' || bytes[j] == b'\'') {
                j += 1;
            }
            // `Authorization: Bearer xyz`: the scheme stays.
            for scheme in ["Bearer ", "Basic ", "Token "] {
                if rest[j..].starts_with(scheme) {
                    j += scheme.len();
                }
            }
            let end = rest[j..]
                .find(|c: char| c.is_whitespace() || "\"',;&)".contains(c))
                .map_or(rest.len(), |e| j + e);
            out.push_str(&rest[..j]);
            if end > j {
                out.push_str("[secret]");
            }
            rest = &rest[end..];
        } else {
            out.push_str(&rest[..j]);
            rest = &rest[j..];
        }
    }
}

/// `SerialNumber: X`, `Serial Number: X`, `serial=X`: the value hidden.
fn serials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = find_ascii_ci(rest, "serial") {
        let mut j = i + "serial".len();
        let bytes = rest.as_bytes();
        while j < bytes.len()
            && (bytes[j].is_ascii_alphabetic() || bytes[j] == b' ' || bytes[j] == b'_')
            && j - i < 20
        {
            j += 1;
        }
        if j < bytes.len() && (bytes[j] == b':' || bytes[j] == b'=') {
            j += 1;
            while j < bytes.len() && bytes[j] == b' ' {
                j += 1;
            }
            let end = rest[j..]
                .find(|c: char| c.is_whitespace() || "\",;)".contains(c))
                .map_or(rest.len(), |e| j + e);
            out.push_str(&rest[..j]);
            if end > j {
                out.push_str("[serial]");
            }
            rest = &rest[end..];
        } else {
            out.push_str(&rest[..i + "serial".len()]);
            rest = &rest[i + "serial".len()..];
        }
    }
    out.push_str(rest);
    out
}

/// File names below a share or disk (`/mnt/user/<share>/…`), home folders
/// and disk IDs (which hold serial numbers) hidden.
fn paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // Not `]`: a placeholder may be part of the path.
    let stops = |c: char| c.is_whitespace() || "\"'`,;)>".contains(c);
    loop {
        let found = [
            "/mnt/",
            "/home/",
            "/dev/disk/by-id/",
            "/dev/disk/by-label/",
            "/dev/disk/by-partlabel/",
        ]
        .iter()
        .filter_map(|p| rest.find(p).map(|i| (i, *p)))
        .min();
        let Some((i, prefix)) = found else {
            out.push_str(rest);
            return out;
        };
        let end = rest[i..].find(stops).map_or(rest.len(), |e| i + e);
        let path = &rest[i..end];
        out.push_str(&rest[..i]);
        let keep = match prefix {
            // /mnt/<disk or user>/<share>/: what follows is hidden, but for
            // Paritas's own folders.
            "/mnt/" => {
                let parts: Vec<&str> = path.splitn(5, '/').collect();
                // ["", "mnt", place, share, rest]
                if parts.len() == 5 && !parts[3].starts_with(".paritas") && !parts[4].is_empty() {
                    Some(format!("/mnt/{}/{}/[path]", parts[2], parts[3]))
                } else {
                    None
                }
            }
            "/home/" => Some("/home/[path]".to_owned()),
            _ => Some(format!("{prefix}[id]")),
        };
        out.push_str(keep.as_deref().unwrap_or(path));
        rest = &rest[end..];
    }
}

/// `[name-1]/kids/birthday.mp4` (a share's files, as Samba names them):
/// what follows a placeholder's `/` hidden.
fn below_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("]/") {
        let open = rest[..i].rfind('[');
        let is_token = open.is_some_and(|o| {
            let inner = &rest[o + 1..i];
            inner.rsplit_once('-').is_some_and(|(cat, n)| {
                !cat.is_empty()
                    && cat.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                    && !n.is_empty()
                    && n.bytes().all(|b| b.is_ascii_digit())
            })
        });
        let start = i + 2;
        let end = rest[start..]
            .find(|c: char| c.is_whitespace() || "\"'`,;)>".contains(c))
            .map_or(rest.len(), |e| start + e);
        // A name ending with `:` (`file.txt: in use`) keeps it.
        let end = if rest[start..end].ends_with(':') {
            end - 1
        } else {
            end
        };
        if is_token && end > start && !rest[start..end].starts_with("[path]") {
            out.push_str(&rest[..start]);
            out.push_str("[path]");
        } else {
            out.push_str(&rest[..start]);
            rest = &rest[start..];
            continue;
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn is_hex_group(s: &str, len: std::ops::RangeInclusive<usize>) -> bool {
    len.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_mac(s: &str) -> bool {
    [':', '-'].iter().any(|&sep| {
        let parts: Vec<&str> = s.split(sep).collect();
        parts.len() == 6 && parts.iter().all(|p| is_hex_group(p, 2..=2))
    })
}

fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5
        && [8, 4, 4, 4, 12]
            .iter()
            .zip(&parts)
            .all(|(&n, p)| is_hex_group(p, n..=n))
}

fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok())
}

fn is_ipv6(s: &str) -> bool {
    if s.len() < 2 || !s.contains(':') {
        return false;
    }
    // An IPv4 address at the end (::ffff:192.0.2.1).
    let (s, v4) = match s.rsplit_once(':') {
        Some((head, tail)) if tail.contains('.') => {
            if !is_ipv4(tail) {
                return false;
            }
            (head, true)
        }
        _ => (s, false),
    };
    let doubles = s.matches("::").count();
    if doubles > 1 {
        return false;
    }
    let groups: Vec<&str> = s.split(':').filter(|g| !g.is_empty()).collect();
    if !groups.iter().all(|g| is_hex_group(g, 1..=4)) {
        return false;
    }
    let wanted = if v4 { 6 } else { 8 };
    if doubles == 1 {
        groups.len() < wanted
    } else {
        groups.len() == wanted
    }
}

/// A long string of letters and digits in both cases: a key or token.
fn long_secret(run: &str) -> bool {
    run.len() >= 32
        && !run.starts_with('/')
        && run.bytes().any(|b| b.is_ascii_uppercase())
        && run.bytes().any(|b| b.is_ascii_lowercase())
        && run.bytes().any(|b| b.is_ascii_digit())
}

/// What the report is made from, read on the server itself.
pub struct Local {
    /// The host name (hidden throughout).
    pub hostname: Option<String>,
    /// The operating system (`/etc/os-release`'s `PRETTY_NAME`).
    pub os: Option<String>,
    /// The Paritas OS release, if it is one.
    pub paritas_os: Option<String>,
    /// The hardware.
    pub hardware: Hardware,
    /// The kernel's messages, or why they could not be read.
    pub kernel: Result<KernelLog, String>,
    /// Other sections, as text: services, block devices, logs.
    pub sections: Vec<(String, String)>,
    /// The names of the folders at the top of the shares (hidden
    /// throughout, unless one is a word that logs use).
    pub folders: Vec<String>,
}

impl Default for Local {
    fn default() -> Local {
        Local {
            hostname: None,
            os: None,
            paritas_os: None,
            hardware: Hardware::default(),
            kernel: Err("not read".into()),
            sections: Vec::new(),
            folders: Vec::new(),
        }
    }
}

/// The most folder names looked for in the report.
const MAX_FOLDERS: usize = 2000;

/// Folder names that are left in the report, as logs are full of them.
const PLAIN_FOLDERS: &[&str] = &[
    "app",
    "apps",
    "appdata",
    "audio",
    "backup",
    "backups",
    "bin",
    "boot",
    "build",
    "conf",
    "config",
    "configs",
    "data",
    "database",
    "disk",
    "disks",
    "docs",
    "documents",
    "download",
    "downloads",
    "error",
    "errors",
    "etc",
    "file",
    "files",
    "home",
    "image",
    "images",
    "input",
    "iso",
    "isos",
    "kernel",
    "library",
    "log",
    "logs",
    "lost+found",
    "media",
    "mount",
    "movies",
    "music",
    "network",
    "output",
    "photos",
    "pictures",
    "public",
    "server",
    "share",
    "shared",
    "shares",
    "software",
    "source",
    "src",
    "storage",
    "system",
    "temp",
    "test",
    "tmp",
    "tools",
    "update",
    "updates",
    "user",
    "users",
    "videos",
    "work",
];

/// The folders at the top of the shares mounted under `root`. Read by a
/// thread that is not waited for long: a disk may not answer.
fn share_folders(root: &std::path::Path) -> Vec<String> {
    let (tell, news) = std::sync::mpsc::channel();
    let root = root.to_owned();
    std::thread::spawn(move || {
        let shares = std::fs::read_dir(root).into_iter().flatten().flatten();
        let names = shares
            .filter_map(|share| std::fs::read_dir(share.path()).ok())
            .flat_map(|dir| dir.flatten())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .take(MAX_FOLDERS);
        for name in names {
            if tell.send(name).is_err() {
                return;
            }
        }
    });
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut out = Vec::new();
    while let Ok(name) =
        news.recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
    {
        out.push(name);
    }
    out
}

/// The services whose state the report shows.
pub const SERVICES: &[&str] = &[
    "paritas",
    "paritas-web",
    "paritas-flash",
    "smbd",
    "nmbd",
    "nfs-server",
    "avahi-daemon",
    "ssh",
    "systemd-networkd",
    "systemd-timesyncd",
    "docker",
    "containerd",
];

fn run(program: &str, args: &[&str]) -> String {
    match std::process::Command::new(program).args(args).output() {
        Ok(out) => {
            let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
            if !out.status.success() && s.trim().is_empty() {
                s = format!(
                    "({program} failed: {})",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            s
        }
        Err(e) => format!("(cannot run {program}: {e})"),
    }
}

fn os_release_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let v = l.strip_prefix(key)?.strip_prefix('=')?;
        Some(v.trim().trim_matches('"').to_owned())
    })
}

impl Local {
    /// Reads them on this system (as root, for the kernel's messages and
    /// the journal).
    pub fn gather() -> Local {
        let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let paritas = std::fs::read_to_string("/etc/paritas-release").unwrap_or_default();
        let mut sections = Vec::new();
        let services = SERVICES
            .iter()
            .map(|s| {
                let state = run("systemctl", &["is-active", s]);
                format!("{s}: {}", state.trim())
            })
            .collect::<Vec<_>>()
            .join("\n");
        let failed = run(
            "systemctl",
            &["--failed", "--plain", "--no-legend", "--no-pager"],
        );
        sections.push((
            "Services".to_owned(),
            format!(
                "{services}\n\nFailed units: {}",
                if failed.trim().is_empty() {
                    "none"
                } else {
                    failed.trim()
                }
            ),
        ));
        sections.push((
            "Block devices".to_owned(),
            run(
                "lsblk",
                &[
                    "-o",
                    "NAME,SIZE,TYPE,TRAN,ROTA,RO,FSTYPE,MOUNTPOINT,MODEL",
                    "-e",
                    "7",
                ],
            ),
        ));
        sections.push((
            "Mounts".to_owned(),
            run("findmnt", &["-l", "-o", "TARGET,SOURCE,FSTYPE,OPTIONS", "-t", "nofuse.portal,nofuse.gvfsd-fuse,noproc,nosysfs,nocgroup2,nodevpts,nomqueue,nodebugfs,notracefs,nobpf,nopstore,noconfigfs,nosecurityfs,nohugetlbfs,nofusectl,noefivarfs,noautofs,nobinfmt_misc,nodevtmpfs"]),
        ));
        let journal = |args: &[&str]| {
            // In UTC: the local offset would tell where the server is.
            let mut all = vec![
                "-b",
                "-o",
                "short-iso",
                "--utc",
                "--no-hostname",
                "-q",
                "--no-pager",
            ];
            all.extend_from_slice(args);
            run("journalctl", &all)
        };
        sections.push((
            "Paritas's log (this boot, the last 400 lines)".to_owned(),
            journal(&[
                "-u",
                "paritas",
                "-u",
                "paritas-web",
                "-u",
                "paritas-flash",
                "-n",
                "400",
            ]),
        ));
        sections.push((
            "Warnings and errors in the system log (this boot, the last 300)".to_owned(),
            journal(&["-p", "warning", "-n", "300"]),
        ));
        let kept = crate::logs::list(std::path::Path::new(crate::logs::DIR));
        sections.push((
            "Logs kept on the stick".to_owned(),
            if kept.is_empty() {
                "none".to_owned()
            } else {
                kept.iter()
                    .map(|l| format!("{} ({} bytes)", l.name, l.bytes))
                    .collect::<Vec<_>>()
                    .join("\n")
            },
        ));
        Local {
            hostname: std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|h| h.trim().to_owned()),
            os: os_release_field(&os_release, "PRETTY_NAME"),
            paritas_os: os_release_field(&paritas, "PARITAS_VERSION"),
            hardware: hardware::read(),
            kernel: hardware::kernel_log(),
            sections,
            folders: share_folders(
                &std::path::Path::new(crate::fs::DEFAULT_MOUNT_ROOT).join("user"),
            ),
        }
    }
}

/// The most of one text section kept (the end of a log, its newest).
pub const MAX_SECTION: usize = 256 * 1024;

/// The diagnostics report, put together from what the server and the
/// system say, and redacted as a whole by [`Report::finish`].
pub struct Report {
    version: String,
    made: u64,
    local: Local,
    server: Vec<(String, Result<Value, String>)>,
    known: Vec<(String, String)>,
    words: Vec<String>,
}

fn utc(secs: u64) -> String {
    let (y, mo, d, h, mi, _) = crate::files::civil(secs as i64);
    format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02} UTC")
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

fn duration(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d} d {h} h")
    } else if h > 0 {
        format!("{h} h {m} min")
    } else {
        format!("{m} min")
    }
}

/// The end of `text`, at most [`MAX_SECTION`] bytes, from a line start.
fn tail(text: &str) -> String {
    if text.len() <= MAX_SECTION {
        return text.to_owned();
    }
    let mut start = text.len() - MAX_SECTION;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let start = text[start..].find('\n').map_or(start, |i| start + i + 1);
    format!("(the first {} bytes left out)\n{}", start, &text[start..])
}

/// A fenced block: its fence longer than any run of backticks inside.
fn fenced(lang: &str, body: &str) -> String {
    let mut fence = "```".to_owned();
    while body.contains(&fence) {
        fence.push('`');
    }
    format!("{fence}{lang}\n{}\n{fence}\n", body.trim_end())
}

impl Report {
    /// A report by `paritas` `version`, made at `made` (seconds since 1970).
    pub fn new(version: &str, made: u64, local: Local) -> Report {
        Report {
            version: version.to_owned(),
            made,
            local,
            server: Vec::new(),
            known: Vec::new(),
            words: Vec::new(),
        }
    }

    /// Words to hide wherever they appear, as asked for.
    pub fn hide(&mut self, words: &[String]) {
        self.words.extend(words.iter().cloned());
    }

    /// A section from the server: its JSON, or why it could not be read.
    pub fn server(&mut self, title: &str, value: Result<Value, String>) {
        self.server.push((title.to_owned(), value));
    }

    /// A name to hide wherever it appears (a user's, say), as `category`.
    pub fn know(&mut self, category: &str, value: &str) {
        self.known.push((category.to_owned(), value.to_owned()));
    }

    /// The report as text (Markdown, to paste or attach), redacted.
    pub fn finish(self) -> String {
        let mut r = Redactor::new();
        if let Some(h) = &self.local.hostname {
            r.know("host", h);
        }
        for (category, value) in &self.known {
            r.know(category, value);
        }
        for name in &self.local.folders {
            let plain = PLAIN_FOLDERS.iter().any(|p| p.eq_ignore_ascii_case(name));
            if !plain && name.chars().count() >= 3 {
                r.know("folder", name);
            }
        }
        for word in &self.words {
            r.hide_word(word);
        }
        // Every value is hidden from the JSON first, so that the text
        // sections lose them too.
        let server: Vec<(String, Result<Value, String>)> = self
            .server
            .iter()
            .map(|(t, v)| {
                (
                    t.clone(),
                    v.as_ref().map(|v| r.json(v)).map_err(Clone::clone),
                )
            })
            .collect();

        let mut out = String::new();
        out.push_str("# Paritas system diagnostics\n\n");
        out.push_str(&format!(
            "Made {} by paritas {}.\n\n",
            utc(self.made),
            self.version
        ));
        out.push_str(
            "Personal and sensitive details were taken out: the host name, IP and MAC \
             addresses, e-mail and web addresses, serial numbers and UUIDs, the names of \
             shares, users, containers and Docker projects, file and folder names, and \
             passwords, keys and tokens. Each is replaced by a placeholder in brackets, the \
             same one wherever it appears (`[name-1]`). Read it through before posting it.\n\n",
        );

        let o = &self.local.hardware.overview;
        let mut system = vec![format!("paritas {}", self.version)];
        match (&self.local.paritas_os, &self.local.os) {
            (Some(p), Some(os)) => system.push(format!("Paritas OS {p} ({os})")),
            (Some(p), None) => system.push(format!("Paritas OS {p}")),
            (None, Some(os)) => system.push(format!("{os} (not the Paritas OS)")),
            (None, None) => {}
        }
        let mut kernel = format!(
            "kernel {} {}",
            o.kernel.as_deref().unwrap_or("?"),
            o.architecture
        );
        if let Some(f) = &o.firmware {
            kernel.push_str(&format!(", started by {f}"));
        }
        system.push(kernel);
        if let Some(up) = o.uptime {
            system.push(format!("up {}", duration(up)));
        }
        if let Some(cpu) = &o.cpu {
            let mut s = format!("processor {cpu}");
            if let (Some(c), Some(t)) = (o.cores, o.threads) {
                s.push_str(&format!(", {c} cores, {t} threads"));
            }
            system.push(s);
        }
        if let Some(m) = o.memory {
            let mut s = format!("memory {}", gib(m));
            if let Some(a) = o.memory_available {
                s.push_str(&format!(", {} available", gib(a)));
            }
            system.push(s);
        }
        for (label, value) in [
            ("system", &o.system),
            ("board", &o.board),
            ("firmware", &o.bios),
        ] {
            if let Some(v) = value {
                system.push(format!("{label} {v}"));
            }
        }
        for s in &o.sensors {
            let value = match s.kind.as_str() {
                "temperature" => format!("{:.0} °C", s.value),
                "fan" => format!("{:.0} RPM", s.value),
                _ => format!("{:.2} V", s.value),
            };
            system.push(format!("sensor {} {}: {value}", s.chip, s.label));
        }
        let system = r.text(&system.join("\n"));
        out.push_str(&format!("## System\n\n{}\n", fenced("", &system)));

        for (title, value) in &server {
            out.push_str(&format!("## {title}\n\n"));
            match value {
                Ok(v) => {
                    let v = r.text_json(v);
                    let pretty = serde_json::to_string_pretty(&v).unwrap_or_default();
                    out.push_str(&fenced("json", &pretty));
                }
                Err(why) => out.push_str(&format!("Not available: {}\n", r.text(why))),
            }
            out.push('\n');
        }

        let hw = &self.local.hardware;
        let mut text_sections: Vec<(String, String)> = Vec::new();
        text_sections.push((
            "PCI devices".into(),
            hw.pci
                .iter()
                .map(hardware::format_pci)
                .collect::<Vec<_>>()
                .join("\n"),
        ));
        text_sections.push((
            "USB devices".into(),
            hw.usb
                .iter()
                .map(hardware::format_usb)
                .collect::<Vec<_>>()
                .join("\n"),
        ));
        if !hw.errors.is_empty() {
            text_sections.push(("Hardware not read".into(), hw.errors.join("\n")));
        }
        match &self.local.kernel {
            Ok(log) => {
                let bad: Vec<_> = log.messages.iter().filter(|m| m.level <= 4).collect();
                let skip = bad.len().saturating_sub(300);
                text_sections.push((
                    format!(
                        "Kernel warnings and errors ({} since the system started{})",
                        bad.len(),
                        if skip > 0 { ", the last 300" } else { "" }
                    ),
                    bad[skip..]
                        .iter()
                        .map(|m| hardware::format_message(m))
                        .collect::<Vec<_>>()
                        .join("\n"),
                ));
                let skip = log.messages.len().saturating_sub(150);
                text_sections.push((
                    "Kernel messages (the last 150)".into(),
                    log.messages[skip..]
                        .iter()
                        .map(hardware::format_message)
                        .collect::<Vec<_>>()
                        .join("\n"),
                ));
            }
            Err(why) => text_sections.push(("Kernel messages".into(), format!("not read: {why}"))),
        }
        text_sections.extend(self.local.sections.iter().cloned());
        for (title, body) in text_sections {
            let body = if body.trim().is_empty() {
                "none".to_owned()
            } else {
                tail(&body)
            };
            out.push_str(&format!("## {title}\n\n{}\n", fenced("", &r.text(&body))));
        }
        r.without_words(&out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_keeps_only_safe_strings() {
        let mut r = Redactor::new();
        let v = r.json(&json!({
            "members": [{"name": "disk 1", "disk": "/dev/sdc", "state": "active",
                         "health": {"model": "WDC WD80EFZZ", "serial": "WD-ABC123", "temperature": 34}}],
            "shares": [{"config": {"name": "Family Photos", "smb": {"write": ["alice"]}}}],
            "users": ["alice", "bob"],
            "settings": {"hostname": "my-nas", "timezone": "Europe/Berlin", "network": {"mode": "dhcp"}},
            "timezones": ["UTC", "Europe/Berlin"],
            "interfaces": [{"name": "enp2s0", "mac": "52:54:00:12:34:56", "addresses": ["192.168.1.23/24"], "up": true}],
            "array_uuid": "3f6c2a1e-8b4d-4e7a-9c15-0d2b6e8f4a71",
            "email": {"server": "smtp.example.net", "password": "hunter2", "level": "warning"},
            "parity_check": {"waiting_for": "for its hours, 01:00 to 06:00",
                             "hours": {"from": "01:00", "to": "06:00"}},
            "new_field": "something personal"
        }));
        let s = v.to_string();
        // Times of day are nobody's, and are in every log.
        let logged = "Dec 25 01:00:12 paritas[790]: it is 01:00";
        assert_eq!(r.text(logged), logged);
        for kept in [
            "for its hours, 01:00 to 06:00",
            r#""from":"01:00""#,
            "disk 1",
            "/dev/sdc",
            "active",
            "WDC WD80EFZZ",
            "dhcp",
            "warning",
            "34",
            "true",
        ] {
            assert!(s.contains(kept), "{kept} kept: {s}");
        }
        for hidden in [
            "WD-ABC123",
            "Family Photos",
            "alice",
            "bob",
            "my-nas",
            "Europe/Berlin",
            "52:54:00",
            "192.168",
            "3f6c2a1e",
            "smtp.example.net",
            "hunter2",
            "something personal",
        ] {
            assert!(!s.contains(hidden), "{hidden} hidden: {s}");
        }
        assert!(v.get("timezones").is_none(), "dropped");
        assert_eq!(v["members"][0]["health"]["serial"], "[serial-1]");
        assert_eq!(
            v["users"][0], v["shares"][0]["config"]["smb"]["write"][0],
            "one placeholder per value"
        );
        assert_eq!(v["users"][0], "[user-1]");
        assert_eq!(
            v["interfaces"][0]["name"], "enp2s0",
            "an interface's name is kept"
        );
        assert_eq!(v["shares"][0]["config"]["name"], "[name-1]");
        assert_eq!(
            v["new_field"], "[new_field-1]",
            "a field not known to be safe is hidden"
        );
        // Then hidden from text too.
        assert_eq!(
            r.text("smbd: alice opened Family Photos from my-nas; ALICE again, alicent not"),
            "smbd: [user-1] opened [name-1] from [host-2]; [user-1] again, alicent not"
        );
    }

    #[test]
    fn addresses_in_text() {
        let mut r = Redactor::new();
        let t = r.text(
            "eth0: 192.168.1.23/24 gw 192.168.1.1, lo 127.0.0.1, any 0.0.0.0:445, \
             fe80::5054:ff:fe12:3456/64 and 2001:db8::1 ::1, mac 52:54:00:AB:cd:01, \
             at 12:34:56 on 2026-12-20, scsi 2:0:0:0, usb 1-1.2, id 8086:1d02",
        );
        assert_eq!(
            t,
            "eth0: [ip-1]/24 gw [ip-2], lo 127.0.0.1, any 0.0.0.0:445, \
             [ip-3]/64 and [ip-4] ::1, mac [mac-1], \
             at 12:34:56 on 2026-12-20, scsi 2:0:0:0, usb 1-1.2, id 8086:1d02"
        );
        assert_eq!(
            r.text("again 192.168.1.23."),
            "again [ip-1].",
            "the same placeholder"
        );
        assert_eq!(
            r.text("uuid 3f6c2a1e-8b4d-4e7a-9c15-0d2b6e8f4a71 ok"),
            "uuid [uuid-1] ok"
        );
        assert_eq!(r.text("::ffff:10.0.0.1"), "[ip-5]");
    }

    #[test]
    fn secrets_and_contacts() {
        let mut r = Redactor::new();
        assert_eq!(
            r.text("login password=hunter2 ok; Token: abc def; Authorization: Bearer eyJhbGci.x.y"),
            "login password=[secret] ok; Token: [secret] def; Authorization: Bearer [secret]"
        );
        // Addresses are put together here, so that no address-like text
        // is in the source.
        let at = |a: &str, b: &str| format!("{a}{}{b}", '@');
        assert_eq!(
            r.text(&format!(
                "mail to {} failed",
                at("Jane.Doe+nas", "mail.example.net")
            )),
            "mail to [email-1] failed"
        );
        let kernel = format!("({})", at("debian-kernel", "lists.debian.org"));
        assert_eq!(r.text(&kernel), kernel, "Debian's own");
        let units = format!(
            "/run/credentials/{} and {}",
            at("getty", "tty1.service"),
            at("user", "1000.service")
        );
        assert_eq!(r.text(&units), units, "systemd units");
        assert_eq!(
            r.text("posting to https://hooks.slack.com/services/T000/B000/XXXX: 404"),
            "posting to [url-1]: 404"
        );
        assert_eq!(
            r.text("feed https://api.github.com/repos/ParitasStorage/ParitasOS/releases"),
            "feed https://api.github.com/repos/ParitasStorage/ParitasOS/releases",
            "the project's own"
        );
        assert_eq!(
            r.text(&format!("http://{}/x", at("user:pw", "github.com"))),
            "[url-2]",
            "credentials in it"
        );
        assert_eq!(
            r.text("resolved nas.home.lan and backup.example.org, not config.json or a.service"),
            "resolved [host-1] and [host-2], not config.json or a.service"
        );
        assert_eq!(
            r.text("key ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGq3x9Lk2mQ7v0Zb8 me"),
            "key ssh-ed25519 [secret] me"
        );
        let sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(r.text(sha), sha, "a checksum is no secret");
    }

    #[test]
    fn serials_and_paths() {
        let mut r = Redactor::new();
        assert_eq!(
            r.text(
                "usb 2-1: SerialNumber: 4C530001\nSerial Number:    WD-WCC4E1234567\nID_SERIAL=abc"
            ),
            "usb 2-1: SerialNumber: [serial]\nSerial Number:    [serial]\nID_SERIAL=[serial]"
        );
        assert_eq!(
            r.text("kept /mnt/user/media/kids/birthday.mp4 open, /mnt/disk1/.paritas/docker fine, /mnt/disk1 and /mnt/user/media too"),
            "kept /mnt/user/media/[path] open, /mnt/disk1/.paritas/docker fine, /mnt/disk1 and /mnt/user/media too"
        );
        r.know("name", "media");
        assert_eq!(
            r.text("alice could not open media/kids/birthday.mp4: denied; media/ alone"),
            "alice could not open [name-1]/[path]: denied; [name-1]/ alone"
        );
        assert_eq!(r.text("[sda]/x"), "[sda]/x", "not a placeholder");
        assert_eq!(
            r.text(&format!(
                "by /dev/disk/by-id/usb-WD_Elements_25A2_575836314135-0:0 and /{}/jane/.ssh",
                "home"
            )),
            "by /dev/disk/by-id/[id] and /home/[path]"
        );
    }

    #[test]
    fn words_not_inside_words() {
        assert_eq!(
            replace_words("tv tvs atv tv.", "tv", "[n]"),
            "[n] tvs atv [n]."
        );
        assert_eq!(replace_words("Ünïcode café", "café", "[n]"), "Ünïcode [n]");
        let mut r = Redactor::new();
        r.know("host", "paritas");
        r.know("user", "x");
        assert_eq!(
            r.text("paritas serve: x y"),
            "paritas serve: x y",
            "common words and single letters stay"
        );
        assert!(is_interface("enp2s0") && is_interface("eth0") && is_interface("br0.10"));
        assert!(!is_interface("ethan") && !is_interface("brother") && !is_interface("eth"));
    }

    #[test]
    fn a_whole_report() {
        let mut local = Local {
            hostname: Some("smith-nas".into()),
            os: Some("Debian GNU/Linux 13 (trixie)".into()),
            paritas_os: Some("0.1.0".into()),
            ..Local::default()
        };
        local.hardware.overview.cpu = Some("Intel Celeron N3450".into());
        local.hardware.usb.push(hardware::UsbDevice {
            port: "2-1".into(),
            id: "152d:0578".into(),
            product: Some("JMS578".into()),
            serial: Some("USBSECRET42".into()),
            drivers: vec!["uas".into()],
            ..Default::default()
        });
        local.kernel = Ok(KernelLog {
            boot_time: 0,
            messages: vec![
                hardware::KernelMessage {
                    seq: 1,
                    level: 6,
                    time: 1.0,
                    text: "smith-nas booted".into(),
                },
                hardware::KernelMessage {
                    seq: 2,
                    level: 3,
                    time: 2.0,
                    text: "sd 0:0:0:0: [sda] tag#1 timing out, Serial Number: ZA1234".into(),
                },
            ],
        });
        local.sections.push((
            "Paritas's log".into(),
            "share Holiday mover: kept /mnt/cache/Holiday/x.jpg\n```".into(),
        ));
        let mut report = Report::new("0.1.0", 1_797_800_000, local);
        report.server(
            "Shares",
            Ok(json!({"shares": [{"config": {"name": "Holiday", "allocation": "fill-up"}}]})),
        );
        report.server("Docker", Err("Docker is off at smith-nas".into()));
        report.know("user", "jane");
        let text = report.finish();
        for gone in ["smith-nas", "Holiday", "ZA1234", "x.jpg"] {
            assert!(!text.contains(gone), "{gone} hidden:\n{text}");
        }
        for kept in [
            "Paritas OS 0.1.0 (Debian GNU/Linux 13 (trixie))",
            "Intel Celeron N3450",
            "fill-up",
            "152d:0578",
            "driver uas",
            "timing out",
            "Kernel warnings and errors (1 since",
            "Not available: Docker is off at [host-1]",
            "## Paritas's log",
            "````",
        ] {
            assert!(text.contains(kept), "{kept} kept:\n{text}");
        }
        assert!(
            text.contains("[name-1] mover: kept /mnt/cache/[name-1]/[path]"),
            "{text}"
        );
        assert!(
            text.starts_with("# Paritas system diagnostics\n\nMade 2026-12-"),
            "{text}"
        );
        assert!(!text.contains("USBSECRET42"), "a USB serial number");
    }

    /// The folders at the top of shares, and words someone asked for.
    #[test]
    fn folders_and_words_of_ones_own() {
        let mut local = Local {
            folders: ["Holiday 2025", "Zoe", "logs", "xy"]
                .map(String::from)
                .to_vec(),
            ..Local::default()
        };
        local.sections.push((
            "Log".into(),
            "copying Holiday 2025 for zoe; logs on SMITHPC; an xy error; Zoetrope".into(),
        ));
        let mut r = Report::new("1", 0, local);
        r.hide(&["smith".into(), " ".into(), "x".into(), "Smith".into()]);
        let text = r.finish();
        assert!(
            text.contains(
                "copying [folder-1] for [folder-2]; logs on [hidden]PC; an xy error; Zoetrope"
            ),
            "{text}"
        );
        let dir = std::env::temp_dir().join(format!("paritas-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("media/Holiday 2025/inner")).unwrap();
        std::fs::write(dir.join("media/file"), "x").unwrap();
        assert_eq!(share_folders(&dir), ["Holiday 2025"]);
        assert!(share_folders(&dir.join("none")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn long_sections_keep_their_end() {
        let long = "line\n".repeat(MAX_SECTION / 5 + 100);
        let t = tail(&format!("first\n{long}last\n"));
        assert!(t.starts_with("(the first ") && t.ends_with("last\n") && !t.contains("first\n"));
        assert!(t.len() < MAX_SECTION + 100);
    }
}
