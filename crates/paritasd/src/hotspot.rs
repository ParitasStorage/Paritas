//! Setting up a server that has no cable: it opens a Wi-Fi network of its own,
//! `PARITAS`, whose only page asks which Wi-Fi it is to join (`paritas wifi
//! hotspot`, in the unit `paritas-hotspot` of the Paritas OS).
//!
//! It is there only as the system starts, if no cable is plugged in, no Wi-Fi
//! network is set, and nobody has set the server up yet, that is, no password was
//! chosen. So it is never a way into a server that is in use.
//!
//! An adapter is either in a network or is one. To try the network that was
//! chosen, the hotspot goes off for up to half a minute, and comes back to say how
//! it went, and at which address the server is then. After that it goes off for good.
//!
//! Anybody nearby can be in the hotspot, and hear what is said in it:
//!
//! - it lets nothing through but this page, the addresses and the names it gives;
//! - the password of the network that is chosen is encrypted by the page, for a key
//!   that the server made for this ([`Sealed`]). That is so by hand, as browsers
//!   have cryptography of their own only on pages with HTTPS, and nobody gives a
//!   certificate for a page in a hotspot. It keeps out who listens, not who puts up
//!   a `PARITAS` of their own;
//! - the code that the first password needs, and that is on the server's screen,
//!   is shown on the page only once the server was let into a network by whoever
//!   asks: a server without a screen could not be set up otherwise.

use crate::wifi::{HeardNetwork, WifiSettings};
use aws_lc_rs::agreement::{PrivateKey, UnparsedPublicKey, X25519, agree};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};

/// The name of the network.
pub const SSID: &str = "PARITAS";
/// The server's address in it (`84-paritas-hotspot.network` of the Paritas OS).
pub const ADDRESS: [u8; 4] = [10, 42, 0, 1];
/// Where its page is answered: requests to port 80 are led there.
pub const PORT: u16 = 8642;

const PAGE: &str = include_str!("hotspot.html");

/// What `wpa_supplicant` makes the network from. Open, as nobody was told a
/// password; on a channel that is allowed everywhere.
pub fn supplicant() -> String {
    format!(
        "# Made by Paritas: the network to set the server up in.\nnetwork={{\n\tssid=\"{SSID}\"\n\t\
         mode=2\n\tfrequency=2437\n\tkey_mgmt=NONE\n}}\n"
    )
}

/// Whether an adapter can be a network, in what `iw phy phy0 info` says.
pub fn can_be_one(text: &str) -> bool {
    let mut lines = text.lines().map(str::trim);
    lines.any(|l| l == "Supported interface modes:")
        && lines
            .take_while(|l| l.starts_with("* "))
            .any(|l| l == "* AP")
}

/// The answer to a question for a name: every name is this server, so that
/// phones and computers find the page by themselves. `None` if it is no question.
pub fn name_answer(question: &[u8]) -> Option<Vec<u8>> {
    let header = question.get(..12)?;
    // A plain question, and one.
    if header[2] & 0xf8 != 0 || header[4..6] != [0, 1] {
        return None;
    }
    let mut at = 12;
    while question.get(at)? != &0 {
        let label = usize::from(question[at]);
        if label > 63 {
            return None;
        }
        at += 1 + label;
    }
    let end = at + 5;
    let kind = question.get(at + 1..end)?;
    // Only addresses of the old kind: there is no other here.
    let address = kind == [0, 1, 0, 1];
    let mut out = header[..2].to_vec();
    out.extend([0x85, 0x80, 0, 1, 0, u8::from(address), 0, 0, 0, 0]);
    out.extend(&question[12..end]);
    if address {
        // Not kept by who asked: the same name is another's a minute later.
        out.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 0, 0, 4]);
        out.extend(ADDRESS);
    }
    Some(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    let pairs = text.as_bytes().chunks(2);
    pairs
        .map(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 16).ok())
        .collect()
}

/// A password as the page sends it: for X25519 with the server's key and one that
/// was made for this, each of 32 bytes. What both know of it is mixed with the
/// password, filled up to 64 bytes, by way of SHA-256, and used once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    /// The page's key.
    pub key: String,
    /// The password, encrypted.
    pub text: String,
    /// What tells that it arrived as it was sent.
    pub tag: String,
}

fn mixed(secret: &[u8], what: &[u8], with: &[u8]) -> [u8; 32] {
    let mut sum = Context::new(&SHA256);
    sum.update(secret);
    sum.update(what);
    sum.update(with);
    sum.finish().as_ref().try_into().expect("32 bytes")
}

impl Sealed {
    fn open(&self, own: &PrivateKey) -> Result<String, String> {
        let broken = || "the password did not arrive whole: try again".to_owned();
        let key = unhex(&self.key)
            .filter(|k| k.len() == 32)
            .ok_or_else(broken)?;
        let text = unhex(&self.text)
            .filter(|t| t.len() == 64)
            .ok_or_else(broken)?;
        let theirs = UnparsedPublicKey::new(&X25519, key);
        let clear = agree(own, &theirs, broken(), |secret| {
            if hex(&mixed(secret, b"paritas tag", &text)) != self.tag {
                return Err(broken());
            }
            let masks = [
                mixed(secret, b"paritas 1", b""),
                mixed(secret, b"paritas 2", b""),
            ]
            .concat();
            Ok(text
                .iter()
                .zip(masks)
                .map(|(t, m)| t ^ m)
                .collect::<Vec<u8>>())
        })?;
        let length = usize::from(clear[0]);
        let password = clear.get(1..=length).ok_or_else(broken)?;
        String::from_utf8(password.to_vec()).map_err(|_| broken())
    }
}

/// What the page is told.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "phase")]
pub enum Phase {
    /// A network is to be chosen; why the last one was not joined, if so.
    #[default]
    Choose,
    /// It was not joined.
    Failed {
        /// Why.
        why: String,
    },
    /// The one that was chosen is tried, without the hotspot.
    Trying {
        /// Its name.
        ssid: String,
    },
    /// It was joined: the hotspot goes off once this was seen.
    Joined {
        /// Its name.
        ssid: String,
        /// The server's address there.
        address: String,
        /// The server's name.
        name: String,
        /// The code for the first password.
        code: Option<String>,
    },
}

/// What was asked on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wish {
    /// Join this network.
    Join(WifiSettings),
    /// What there is to know was seen: be in the network for good.
    Finish,
}

#[derive(Deserialize)]
struct Choice {
    country: String,
    ssid: String,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    password: Option<Sealed>,
}

/// An answer of the page: its status, the kind or, for 302, the place, and the
/// body.
pub type Answer = (u16, &'static str, String);

/// The page of the hotspot.
pub struct Portal {
    own: PrivateKey,
    public: String,
    networks: Vec<HeardNetwork>,
    countries: Vec<(String, String)>,
    /// What it says now.
    pub phase: Phase,
}

impl std::fmt::Debug for Portal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Portal").finish_non_exhaustive()
    }
}

impl Portal {
    /// One that offers `networks`, which were heard before the hotspot went on.
    pub fn new(
        networks: Vec<HeardNetwork>,
        countries: Vec<(String, String)>,
    ) -> Result<Portal, String> {
        let failed = |_| "no key can be made here".to_owned();
        let own = PrivateKey::generate(&X25519).map_err(failed)?;
        let public = hex(own.compute_public_key().map_err(failed)?.as_ref());
        Ok(Portal {
            own,
            public,
            networks,
            countries,
            phase: Phase::default(),
        })
    }

    /// The networks that were heard since.
    pub fn heard(&mut self, networks: Vec<HeardNetwork>) {
        if !networks.is_empty() {
            self.networks = networks;
        }
    }

    /// Answers a request to `host` for `path`, and says what is to be done.
    pub fn answer(
        &mut self,
        method: &str,
        host: &str,
        path: &str,
        body: &[u8],
    ) -> (Answer, Option<Wish>) {
        let here = ADDRESS.map(|b| b.to_string()).join(".");
        let host = host.split(':').next().unwrap_or_default();
        // Whatever a phone looks for to see whether there is internet: led here,
        // which has it open the page by itself.
        if host != here {
            return ((302, PLACE, String::new()), None);
        }
        let json = |value: serde_json::Value| (200, "application/json", value.to_string());
        let error = |why: &str| {
            (
                400,
                "application/json",
                serde_json::json!({ "error": why }).to_string(),
            )
        };
        match (method, path) {
            ("GET", "/") => ((200, "text/html; charset=utf-8", PAGE.to_owned()), None),
            ("GET", "/state") => {
                let state = serde_json::json!({
                    "key": self.public,
                    "networks": self.networks,
                    "countries": self.countries,
                    "state": self.phase,
                });
                (json(state), None)
            }
            ("POST", "/join") => match self.choice(body) {
                Ok(wish) => {
                    self.phase = Phase::Trying {
                        ssid: wish.ssid.clone(),
                    };
                    (json(serde_json::json!({})), Some(Wish::Join(wish)))
                }
                Err(why) => (error(&why), None),
            },
            ("POST", "/finish") if matches!(self.phase, Phase::Joined { .. }) => {
                (json(serde_json::json!({})), Some(Wish::Finish))
            }
            ("POST", _) => (error("not now"), None),
            _ => ((302, PLACE, String::new()), None),
        }
    }

    fn choice(&self, body: &[u8]) -> Result<WifiSettings, String> {
        if !matches!(self.phase, Phase::Choose | Phase::Failed { .. }) {
            return Err("a network is being tried already".into());
        }
        let choice: Choice =
            serde_json::from_slice(body).map_err(|_| "it did not arrive whole: try again")?;
        let password = choice.password.map(|p| p.open(&self.own)).transpose()?;
        let wish = WifiSettings {
            country: choice.country,
            ssid: choice.ssid,
            password: password.filter(|p| !p.is_empty()),
            hidden: choice.hidden,
        };
        wish.check()?;
        Ok(wish)
    }
}

/// Where everything is led to.
const PLACE: &str = "http://10.42.0.1/";

#[cfg(target_os = "linux")]
pub use run::run;

#[cfg(target_os = "linux")]
mod run {
    use super::*;
    use crate::docker::Programs;
    use crate::wifi::Wifi;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    /// How long a cable, and an adapter, are waited for.
    const CABLE: Duration = Duration::from_secs(25);
    const ADAPTER: Duration = Duration::from_secs(25);
    /// How long the page says how it went, if nobody says that it was seen.
    const SEEN: Duration = Duration::from_secs(240);
    const CONFIG: &str = "/run/paritas/hotspot.conf";
    /// Shown on the screen's login, if there is one.
    const ISSUE: &str = "/etc/issue.d/paritas-hotspot.issue";
    const CHAIN: &str = "PARITAS-HOTSPOT";

    /// Whether a cable is plugged in: any real wired port with a link, other than
    /// those in `but`, which a test is reached by.
    fn has_cable(but: &[String]) -> bool {
        let all = std::fs::read_dir("/sys/class/net");
        all.into_iter().flatten().flatten().any(|e| {
            let at = e.path();
            if but.iter().any(|b| e.file_name() == b.as_str()) {
                return false;
            }
            let text = |f: &str| std::fs::read_to_string(at.join(f)).unwrap_or_default();
            at.join("device").exists()
                && !at.join("phy80211").exists()
                && text("type").trim() == "1"
                && text("carrier").trim() == "1"
        })
    }

    /// The hotspot, as long as it is on.
    struct Spot<'a> {
        programs: &'a dyn Programs,
        adapter: String,
        running: Option<Child>,
    }

    impl Spot<'_> {
        fn run(&self, program: &str, args: &[&str]) -> Result<(), String> {
            self.programs.run(program, args).map(drop)
        }

        fn on(&mut self) -> Result<(), String> {
            let text = supplicant();
            if let Some(folder) = Path::new(CONFIG).parent() {
                std::fs::create_dir_all(folder).map_err(|e| format!("{CONFIG}: {e}"))?;
            }
            crate::record::save(Path::new(CONFIG), text.as_bytes())
                .map_err(|e| format!("{CONFIG}: {e}"))?;
            let child = Command::new("wpa_supplicant")
                .args(["-c", CONFIG, "-i", &self.adapter, "-D", "nl80211"])
                .stdin(Stdio::null())
                .spawn();
            self.running = Some(child.map_err(|e| format!("wpa_supplicant: {e}"))?);
            let since = Instant::now();
            loop {
                let now = self.programs.run("iw", &["dev", &self.adapter, "info"])?;
                if now.contains("type AP") && now.contains("channel") {
                    break;
                }
                let ended = self.running.as_mut().map(|c| c.try_wait());
                if since.elapsed() > Duration::from_secs(15) || matches!(ended, Some(Ok(Some(_)))) {
                    self.off();
                    return Err("the adapter did not open a network".into());
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            self.run("networkctl", &["reconfigure", &self.adapter])
        }

        fn off(&mut self) {
            if let Some(mut child) = self.running.take() {
                // SAFETY: asks a child of this process to end.
                unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
                let _ = child.wait();
            }
            let _ = self.run("ip", &["link", "set", "dev", &self.adapter, "down"]);
            let _ = self.run("iw", &["dev", &self.adapter, "set", "type", "managed"]);
            let _ = self.run("ip", &["address", "flush", "dev", &self.adapter]);
        }

        /// Lets through what the page needs, and nothing else.
        fn guard(&self, on: bool) -> Result<(), String> {
            let port = PORT.to_string();
            let to = ["-i", self.adapter.as_str(), "-j", CHAIN];
            for program in ["iptables", "ip6tables"] {
                let _ = self.run(program, &[&["-D", "INPUT"], &to[..]].concat());
                let _ = self.run(program, &["-F", CHAIN]);
                let _ = self.run(program, &["-X", CHAIN]);
            }
            let lead = [
                "PREROUTING",
                "-i",
                &self.adapter,
                "-p",
                "tcp",
                "--dport",
                "80",
                "-j",
                "REDIRECT",
                "--to-ports",
                &port,
            ];
            let _ = self.run("iptables", &[&["-t", "nat", "-D"], &lead[..]].concat());
            if !on {
                return Ok(());
            }
            self.run("iptables", &[&["-t", "nat", "-A"], &lead[..]].concat())?;
            for program in ["iptables", "ip6tables"] {
                self.run(program, &["-N", CHAIN])?;
                if program == "iptables" {
                    for (kind, ports) in [("udp", "53,67"), ("tcp", port.as_str())] {
                        let rule = [
                            "-A",
                            CHAIN,
                            "-p",
                            kind,
                            "-m",
                            "multiport",
                            "--dports",
                            ports,
                        ];
                        self.run(program, &[&rule[..], &["-j", "ACCEPT"]].concat())?;
                    }
                }
                self.run(program, &["-A", CHAIN, "-j", "DROP"])?;
                self.run(program, &[&["-I", "INPUT", "1"], &to[..]].concat())?;
            }
            Ok(())
        }
    }

    impl Drop for Spot<'_> {
        fn drop(&mut self) {
            self.off();
            let _ = self.guard(false);
            let _ = std::fs::remove_file(ISSUE);
            let _ = self.run("agetty", &["--reload"]);
        }
    }

    /// The first adapter that can be a network.
    fn adapter(programs: &dyn Programs) -> Option<String> {
        let text = programs.run("iw", &["dev"]).ok()?;
        crate::wifi::adapters_in(&text).into_iter().find(|name| {
            let at = Path::new("/sys/class/net").join(name).join("phy80211/name");
            let phy = std::fs::read_to_string(at).unwrap_or_default();
            let info = programs.run("iw", &["phy", phy.trim(), "info"]);
            info.is_ok_and(|i| can_be_one(&i))
        })
    }

    fn answer_names(socket: &UdpSocket) {
        let mut buf = [0; 1500];
        while let Ok((n, from)) = socket.recv_from(&mut buf) {
            if let Some(answer) = name_answer(&buf[..n]) {
                let _ = socket.send_to(&answer, from);
            }
        }
    }

    /// Reads one request, answers it, and hands on what was wished.
    fn serve(stream: TcpStream, portal: &Mutex<Portal>, wishes: &mpsc::Sender<Wish>) {
        let limit = Some(Duration::from_secs(5));
        let _ = (
            stream.set_read_timeout(limit),
            stream.set_write_timeout(limit),
        );
        let Ok(mut out) = stream.try_clone() else {
            return;
        };
        // No more than a request of this page has.
        let mut from = BufReader::new(stream.take(16 << 10));
        let mut line = String::new();
        if from.read_line(&mut line).is_err() {
            return;
        }
        let mut words = line.split_whitespace();
        let (Some(method), Some(path)) = (words.next(), words.next()) else {
            return;
        };
        let (method, path) = (method.to_owned(), path.to_owned());
        let (mut host, mut length) = (String::new(), 0);
        loop {
            let mut line = String::new();
            if from.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            let Some((name, value)) = line.split_once(':') else {
                return;
            };
            match name.to_ascii_lowercase().as_str() {
                "host" => host = value.trim().to_owned(),
                "content-length" => length = value.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
        let mut body = vec![0; length.min(8 << 10)];
        if from.read_exact(&mut body).is_err() {
            return;
        }
        let path = path.split('?').next().unwrap_or_default();
        let ((status, kind, text), wish) =
            portal.lock().unwrap().answer(&method, &host, path, &body);
        let head = match status {
            302 => format!("HTTP/1.1 302 Found\r\nLocation: {kind}\r\n"),
            200 => format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n"),
            _ => format!("HTTP/1.1 400 Bad Request\r\nContent-Type: {kind}\r\n"),
        };
        let rest = format!(
            "Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            text.len()
        );
        let sent = out.write_all([head, rest, text].concat().as_bytes());
        if let (Ok(()), Some(wish)) = (sent, wish) {
            let _ = wishes.send(wish);
        }
    }

    fn answer_requests(
        listener: &TcpListener,
        portal: &Arc<Mutex<Portal>>,
        wishes: &mpsc::Sender<Wish>,
    ) {
        let busy = Arc::new(());
        for stream in listener.incoming().flatten() {
            // More than a few phones at once are not served.
            if Arc::strong_count(&busy) > 24 {
                continue;
            }
            let (portal, wishes, busy) = (Arc::clone(portal), wishes.clone(), Arc::clone(&busy));
            std::thread::spawn(move || {
                let _busy = busy;
                serve(stream, &portal, &wishes);
            });
        }
    }

    /// Opens the hotspot if there is a reason to, until the server is in a
    /// network. A cable in one of the ports `but` does not count. `password` is the file that is there once it was set up, and
    /// `code` the one with the code for that.
    pub fn run(
        wifi: &Wifi,
        password: &Path,
        code: &Path,
        but: &[String],
    ) -> Result<String, String> {
        let programs = crate::docker::system_programs();
        let programs = &*programs;
        if password.exists() {
            return Ok("this server is set up: no hotspot".into());
        }
        let info = wifi.info();
        if let Some(why) = info.unavailable {
            return Err(why);
        }
        if info.network.is_some() {
            return Ok("a Wi-Fi network is set: no hotspot".into());
        }
        let since = Instant::now();
        while since.elapsed() < CABLE {
            if has_cable(but) {
                return Ok("a cable is plugged in: no hotspot".into());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let name = loop {
            if let Some(name) = adapter(programs) {
                break name;
            }
            if since.elapsed() > CABLE + ADAPTER {
                return Ok("no Wi-Fi adapter that can open a network: no hotspot".into());
            }
            std::thread::sleep(Duration::from_secs(1));
        };
        // Before it is a network: it can listen for others only now.
        let heard = wifi.scan().unwrap_or_default();
        let portal = Arc::new(Mutex::new(Portal::new(heard, info.countries)?));
        let mut spot = Spot {
            programs,
            adapter: name,
            running: None,
        };
        spot.guard(true)?;
        spot.on()?;
        eprintln!("paritas: no cable: the Wi-Fi network {SSID} is open to set the server up");
        let said = format!(
            "No network cable is plugged in. To set up this server, connect a phone or a computer to\n\
             the Wi-Fi network {SSID}, and open http://10.42.0.1/ there.\n\n"
        );
        if std::fs::create_dir_all("/etc/issue.d").is_ok() && std::fs::write(ISSUE, said).is_ok() {
            let _ = spot.run("agetty", &["--reload"]);
        }
        let (wishes, wished) = mpsc::channel();
        let names = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 53)).map_err(|e| format!("53: {e}"))?;
        let pages =
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)).map_err(|e| format!("{PORT}: {e}"))?;
        std::thread::spawn(move || answer_names(&names));
        {
            let portal = Arc::clone(&portal);
            std::thread::spawn(move || answer_requests(&pages, &portal, &wishes));
        }
        loop {
            match wished.recv_timeout(Duration::from_secs(2)) {
                Ok(Wish::Join(new)) => {
                    if try_out(wifi, &mut spot, &portal, &new, code)? {
                        let _ = wished.recv_timeout(SEEN);
                        // The answer is on its way.
                        std::thread::sleep(Duration::from_secs(1));
                        break;
                    }
                }
                // Nothing was joined that could be gone into.
                Ok(Wish::Finish) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if password.exists() || has_cable(but) {
                        return Ok("the server is reached by cable now: the hotspot ends".into());
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("its page ended".into()),
            }
        }
        let unit = format!("paritas-wifi@{}.service", spot.adapter);
        drop(spot);
        programs.run("systemctl", &["restart", &unit])?;
        Ok("the server is in the network that was chosen: the hotspot ends".into())
    }

    /// Joins the network without the hotspot, which then says how it went. Whether
    /// it was joined.
    fn try_out(
        wifi: &Wifi,
        spot: &mut Spot<'_>,
        portal: &Mutex<Portal>,
        new: &WifiSettings,
        code: &Path,
    ) -> Result<bool, String> {
        // The page is told that it is left alone for a while.
        std::thread::sleep(Duration::from_millis(1500));
        spot.off();
        let joined = wifi.join_first(new);
        let heard = match joined {
            Ok(_) => Vec::new(),
            Err(_) => wifi.scan().unwrap_or_default(),
        };
        let phase = match joined {
            Ok(address) => Phase::Joined {
                ssid: new.ssid.clone(),
                address,
                name: std::fs::read_to_string("/etc/hostname")
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                code: std::fs::read_to_string(code)
                    .ok()
                    .map(|c| c.trim().to_owned()),
            },
            Err(why) => {
                eprintln!("paritas: {} was not joined: {why}", new.ssid);
                Phase::Failed { why }
            }
        };
        let done = matches!(phase, Phase::Joined { .. });
        {
            let mut portal = portal.lock().unwrap();
            portal.phase = phase;
            portal.heard(heard);
        }
        // Its unit has the adapter still, and is started again after this.
        let unit = format!("paritas-wifi@{}.service", spot.adapter);
        let _ = spot.run("systemctl", &["stop", &unit]);
        match spot.on() {
            // In the network, that nobody hears of it is no reason to stay out.
            Err(e) if done => eprintln!("paritas: the hotspot did not come back: {e}"),
            other => other?,
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::Security;

    fn portal() -> Portal {
        let heard = vec![HeardNetwork {
            ssid: "Home".into(),
            signal: 80,
            security: Security::Password,
        }];
        Portal::new(heard, vec![("DE".into(), "Germany".into())]).unwrap()
    }

    /// As the page does it.
    fn seal(password: &str, public: &str) -> Sealed {
        let own = PrivateKey::generate(&X25519).unwrap();
        let theirs = UnparsedPublicKey::new(&X25519, unhex(public).unwrap());
        let mut clear = vec![password.len() as u8];
        clear.extend(password.as_bytes());
        clear.resize(64, 0);
        let (text, tag) = agree(&own, &theirs, (), |secret| {
            let masks = [
                mixed(secret, b"paritas 1", b""),
                mixed(secret, b"paritas 2", b""),
            ]
            .concat();
            let text: Vec<u8> = clear.iter().zip(masks).map(|(c, m)| c ^ m).collect();
            let tag = hex(&mixed(secret, b"paritas tag", &text));
            Ok((hex(&text), tag))
        })
        .unwrap();
        Sealed {
            key: hex(own.compute_public_key().unwrap().as_ref()),
            text,
            tag,
        }
    }

    #[test]
    fn a_network_is_chosen_with_an_encrypted_password() {
        let mut p = portal();
        let state = p.answer("GET", "10.42.0.1", "/state", b"").0;
        let state: serde_json::Value = serde_json::from_str(&state.2).unwrap();
        assert_eq!(state["state"]["phase"], "choose");
        assert_eq!(state["networks"][0]["ssid"], "Home");
        let sealed = seal("long enough", state["key"].as_str().unwrap());
        let ask = |password: &Sealed| {
            let ask = serde_json::json!({"country": "DE", "ssid": "Home", "password": password});
            ask.to_string().into_bytes()
        };
        assert!(
            !String::from_utf8(ask(&sealed))
                .unwrap()
                .contains("long enough")
        );
        // One that was changed on its way, or was for another.
        for broken in [
            Sealed {
                text: "00".repeat(64),
                ..sealed.clone()
            },
            Sealed {
                key: "short".into(),
                ..sealed.clone()
            },
            seal("long enough", &portal().public),
        ] {
            let (answer, wish) = p.answer("POST", "10.42.0.1", "/join", &ask(&broken));
            assert!(answer.0 == 400 && wish.is_none(), "{answer:?}");
        }
        let (answer, wish) = p.answer("POST", "10.42.0.1", "/join", &ask(&sealed));
        assert_eq!(answer.0, 200);
        let Some(Wish::Join(new)) = wish else {
            panic!("no wish");
        };
        assert_eq!(new.password.as_deref(), Some("long enough"));
        // One at a time; and it is not finished before it was begun.
        assert_eq!(
            p.answer("POST", "10.42.0.1", "/join", &ask(&sealed)).0.0,
            400
        );
        assert!(p.answer("POST", "10.42.0.1", "/finish", b"").1.is_none());
        p.phase = Phase::Joined {
            ssid: "Home".into(),
            address: "192.0.2.5".into(),
            name: "paritas".into(),
            code: Some("ABCD-EFGH".into()),
        };
        let said = p.answer("GET", "10.42.0.1:80", "/state", b"").0.2;
        assert!(said.contains("192.0.2.5") && said.contains("ABCD-EFGH"));
        assert_eq!(
            p.answer("POST", "10.42.0.1", "/finish", b"").1,
            Some(Wish::Finish)
        );
    }

    #[test]
    fn whatever_is_looked_for_leads_to_the_page() {
        let mut p = portal();
        for (host, path) in [
            ("captive.apple.com", "/hotspot-detect.html"),
            ("connectivitycheck.gstatic.com", "/generate_204"),
            ("www.msftconnecttest.com", "/connecttest.txt"),
            ("10.42.0.1", "/favicon.ico"),
            ("", "/"),
        ] {
            let answer = p.answer("GET", host, path, b"").0;
            assert_eq!(
                (answer.0, answer.1),
                (302, "http://10.42.0.1/"),
                "{host}{path}"
            );
        }
        let page = p.answer("GET", "10.42.0.1", "/", b"").0;
        assert!(page.0 == 200 && page.2.contains("<title>"));
        // Before anything was joined, the code is nowhere.
        assert!(
            !p.answer("GET", "10.42.0.1", "/state", b"")
                .0
                .2
                .contains("code")
        );
        assert!(
            !p.answer("POST", "10.42.0.1", "/join", b"no json")
                .0
                .2
                .is_empty()
        );
    }

    #[test]
    fn every_name_is_this_server() {
        let mut ask = vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        ask.extend(b"\x07captive\x05apple\x03com\x00\x00\x01\x00\x01");
        let answer = name_answer(&ask).unwrap();
        assert_eq!(answer[..2], [0x12, 0x34]);
        assert_eq!(answer[6..8], [0, 1]);
        assert!(answer.ends_with(&[0, 4, 10, 42, 0, 1]));
        // An address of the new kind: none, which is no error.
        let at = ask.len() - 3;
        ask[at] = 28;
        let answer = name_answer(&ask).unwrap();
        assert!(answer[6..8] == [0, 0] && answer.len() == ask.len());
        for broken in [&ask[..10], &ask[..20], &[0xff; 40][..], &[][..]] {
            assert_eq!(name_answer(broken), None);
        }
    }

    #[test]
    fn what_an_adapter_can_be() {
        let text = "Wiphy phy0\n\tSupported interface modes:\n\t\t * IBSS\n\t\t * managed\n\t\t * AP\n\t\t * AP/VLAN\n\tBand 1:\n";
        assert!(can_be_one(text));
        assert!(!can_be_one(&text.replace("\t\t * AP\n", "")));
        assert!(!can_be_one("\t\t * AP\n"));
        assert!(supplicant().contains("ssid=\"PARITAS\"") && supplicant().contains("mode=2"));
    }
}
