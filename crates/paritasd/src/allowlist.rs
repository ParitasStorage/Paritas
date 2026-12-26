//! Who may reach the server, on the Paritas OS: the networks it is in and
//! Tailscale, those the user adds, and nobody else, unless a service is opened
//! to everyone.
//!
//! Most routers keep the internet from what is behind them. Where one does
//! not, as some do not for IPv6, or where the server has a public address,
//! the shares and this server's page would be open to the world. So the kernel
//! drops what comes from elsewhere before any program sees it.
//!
//! It is a list of who may, for all there is on the server, and not of what is
//! closed: NFS alone listens on ports that differ after each start. What the
//! containers publish is passed on by Docker without coming to the server
//! itself, and has rules of its own.
//!
//! The rules are in chains of their own in the `mangle` table, which neither
//! Docker nor Tailscale uses in these places: their rules and these do not
//! depend on who came first. They stay while this server is started again.

use crate::docker::Programs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;

/// Where what is chosen is kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/allowlists.json";
/// The chain for what comes to the server, and that for what goes on to the
/// containers.
const HERE: &str = "PARITAS-HERE";
const CONTAINERS: &str = "PARITAS-APPS";
/// The most networks that can be added.
const MOST: usize = 64;

/// Said where it is not managed.
pub const NOT_MANAGED: &str = "who may reach the server is kept by Paritas on the Paritas OS \
     only: on another system, use its firewall";

/// Networks that are nobody's on the internet: a home's are among them.
const PRIVATE: [&str; 4] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
];
const PRIVATE_V6: [&str; 2] = ["fc00::/7", "fe80::/10"];

/// What can be opened to everyone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    /// The web page.
    Web,
    /// The shares, over SMB and NFS.
    Shares,
    /// SSH.
    Ssh,
    /// The copies of other servers (Mirror Backup).
    Mirror,
    /// What Docker's containers publish.
    Containers,
}

impl Service {
    /// All of them.
    pub const ALL: [Service; 5] = [
        Service::Web,
        Service::Shares,
        Service::Ssh,
        Service::Mirror,
        Service::Containers,
    ];

    /// Its name, as given to `paritas allowlist`.
    pub fn name(self) -> &'static str {
        match self {
            Service::Web => "web",
            Service::Shares => "shares",
            Service::Ssh => "ssh",
            Service::Mirror => "mirror",
            Service::Containers => "containers",
        }
    }

    /// The one named `name`.
    pub fn parse(name: &str) -> Result<Service, String> {
        let found = Service::ALL.into_iter().find(|s| s.name() == name);
        found.ok_or_else(|| {
            let all = Service::ALL.map(Service::name).join(", ");
            format!("{name:?} is no service here: use {all}")
        })
    }

    /// Its TCP ports on the server itself.
    fn ports(self) -> &'static str {
        match self {
            Service::Web => "80,443",
            Service::Shares => "139,445,2049",
            Service::Ssh => "22",
            Service::Mirror => "8480,8481",
            Service::Containers => "",
        }
    }
}

fn yes() -> bool {
    true
}

fn containers() -> Vec<Service> {
    vec![Service::Containers]
}

/// What the user chooses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowlistSettings {
    /// Whether there are allowlists at all.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The services everyone may reach. Containers at first: whoever
    /// publishes one to the internet did that on purpose, at the router.
    #[serde(default = "containers")]
    pub open: Vec<Service>,
    /// Networks and addresses that may, besides the ones here.
    #[serde(default)]
    pub networks: Vec<String>,
}

impl Default for AllowlistSettings {
    fn default() -> AllowlistSettings {
        AllowlistSettings {
            enabled: true,
            open: containers(),
            networks: Vec::new(),
        }
    }
}

/// An address and how many of its bits count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Network(IpAddr, u8);

impl Network {
    fn parse(text: &str) -> Result<Network, String> {
        let bad = || {
            format!(
                "{text:?} is no network: give one such as 203.0.113.0/24, 2001:db8::/48 or an address"
            )
        };
        let (address, bits) = match text.split_once('/') {
            Some((a, b)) => (a, Some(b.parse::<u8>().map_err(|_| bad())?)),
            None => (text, None),
        };
        let address: IpAddr = address.parse().map_err(|_| bad())?;
        let most = if address.is_ipv4() { 32 } else { 128 };
        let bits = bits.unwrap_or(most);
        if bits > most {
            return Err(bad());
        }
        Ok(Network(address, bits).cut())
    }

    /// Without the bits that do not count.
    fn cut(self) -> Network {
        let Network(address, bits) = self;
        let address = match address {
            IpAddr::V4(a) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
                IpAddr::V4((u32::from(a) & mask).into())
            }
            IpAddr::V6(a) => {
                let mask = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
                IpAddr::V6((u128::from(a) & mask).into())
            }
        };
        Network(address, bits)
    }

    fn holds(self, address: IpAddr) -> bool {
        address.is_ipv4() == self.0.is_ipv4() && Network(address, self.1).cut() == self
    }
}

impl std::fmt::Display for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.0, self.1)
    }
}

impl AllowlistSettings {
    /// Checks what was given, and puts it in order.
    pub fn check(&mut self) -> Result<(), String> {
        self.open.sort();
        self.open.dedup();
        let mut networks: Vec<String> = Vec::new();
        for text in &self.networks {
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let network = Network::parse(text)?;
            if network.1 == 0 {
                return Err(format!(
                    "{text} is everyone: open the services instead, or turn the allowlists off"
                ));
            }
            let network = network.to_string();
            if !networks.contains(&network) {
                networks.push(network);
            }
        }
        if networks.len() > MOST {
            return Err(format!("at most {MOST} networks can be added"));
        }
        self.networks = networks;
        Ok(())
    }

    /// Whether `address` may reach `service`, with the server in the networks
    /// `here`.
    pub fn lets_in(&self, service: Service, address: IpAddr, here: &[String]) -> bool {
        let address = address.to_canonical();
        if !self.enabled || self.open.contains(&service) || address.is_loopback() {
            return true;
        }
        // Tailscale's come by its own interface, whoever has them there.
        let tailscale = ["100.64.0.0/10", "fd7a:115c:a1e0::/48"];
        let fixed = PRIVATE.iter().chain(&PRIVATE_V6).chain(&tailscale);
        fixed
            .copied()
            .chain(here.iter().map(String::as_str))
            .chain(self.networks.iter().map(String::as_str))
            .filter_map(|n| Network::parse(n).ok())
            .any(|n| n.holds(address))
    }
}

/// How it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowlistInfo {
    /// Why it cannot be used here, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// What is chosen.
    pub settings: AllowlistSettings,
    /// The networks the server is in, which may always reach it.
    #[serde(default)]
    pub here: Vec<String>,
    /// How many attempts from elsewhere were refused since the rules were last
    /// written.
    #[serde(default)]
    pub refused: u64,
    /// What is wrong, if anything is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What was last done.
#[derive(Debug, Default)]
struct State {
    /// The rules in use, for each kind of address.
    rules: Option<[String; 2]>,
    here: Vec<String>,
    error: Option<String>,
}

/// Keeps the kernel's rules as they are chosen.
pub struct Allowlist {
    config: Option<PathBuf>,
    programs: Box<dyn Programs>,
    /// Held while something is changed.
    state: Mutex<State>,
}

impl std::fmt::Debug for Allowlist {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Allowlist")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Default for Allowlist {
    fn default() -> Allowlist {
        Allowlist::new(None)
    }
}

/// Answers what is asked of it; hands back any other request.
pub fn answer(
    allowlist: &Allowlist,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    Ok(match req {
        Request::Allowlist => Response::Allowlist(Box::new(allowlist.info())),
        Request::SetAllowlist { settings } => match allowlist.set(settings) {
            Ok(m) => Response::Done(m),
            Err(e) => Response::Error(e),
        },
        other => return Err(Box::new(other)),
    })
}

/// The networks an interface of the server is in, from what `ip -j route` says:
/// those it reaches without a router. Not Docker's and the like, which are
/// private anyway, and not one so large that it is no home's.
fn networks_here(routes: &str) -> Vec<Network> {
    let routes: Vec<serde_json::Value> = serde_json::from_str(routes).unwrap_or_default();
    let direct = routes.iter().filter(|r| {
        let flat = |k: &str| r.get(k).is_none();
        flat("gateway") && flat("via") && flat("nexthops") && flat("type")
    });
    let mut found = Vec::new();
    for r in direct {
        let (Some(to), Some(by)) = (r["dst"].as_str(), r["dev"].as_str()) else {
            continue;
        };
        let own = ["lo", "docker", "br-", "veth", "tailscale", "virbr"];
        let Ok(network) = Network::parse(to) else {
            continue; // the default one
        };
        let least = if network.0.is_ipv4() { 8 } else { 32 };
        if !own.iter().any(|o| by.starts_with(o)) && network.1 >= least && !found.contains(&network)
        {
            found.push(network);
        }
    }
    found
}

/// The ports that containers have open on the server itself, from what
/// `ss -Hltunp` says: Docker has a program there that passes on what comes
/// over IPv6, and a container may be in the server's own network. `contained`
/// says whether a process is in a container.
///
/// Not a port that another program has open too, as mDNS is, nor one that a
/// program got for a question of its own.
fn container_ports(sockets: &str, contained: &dyn Fn(u32) -> bool) -> BTreeSet<(bool, u16)> {
    let (mut theirs, mut others) = (BTreeSet::new(), BTreeSet::new());
    for line in sockets.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let (Some(kind), Some(at)) = (words.first(), words.get(4)) else {
            continue;
        };
        let Some(port) = at.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) else {
            continue;
        };
        let udp = *kind == "udp";
        let by: Vec<&str> = line.split("(\"").skip(1).collect();
        let contains = |p: &&str| {
            let pid = p.split("pid=").nth(1).map(|r| r.split(',').next());
            let pid = pid.flatten().and_then(|n| n.parse().ok());
            p.starts_with("docker-proxy\"") || pid.is_some_and(contained)
        };
        if !by.is_empty() && by.iter().all(contains) {
            if !udp || port < 32768 {
                theirs.insert((udp, port));
            }
        } else {
            others.insert((udp, port));
        }
    }
    theirs.difference(&others).copied().collect()
}

/// Whether process `pid` is in one of Docker's containers.
fn in_container(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|c| c.contains("docker"))
}

/// Whether the kernel has the `rules`, as far as what `iptables-save` says
/// shows: as many of them, and entered from where they have to be.
fn in_use(rules: &str, saved: &str) -> bool {
    let entered = |from: &str, chain: &str| {
        let jump = format!("-A {from} -j {chain}");
        saved.lines().any(|l| l.trim_end() == jump)
    };
    let many = |text: &str, chain: &str| {
        let begins = format!("-A {chain} ");
        text.lines().filter(|l| l.starts_with(&begins)).count()
    };
    entered("INPUT", HERE)
        && entered("FORWARD", CONTAINERS)
        && [HERE, CONTAINERS]
            .iter()
            .all(|c| many(rules, c) == many(saved, c))
}

/// The rules for `iptables-restore`, or for `ip6tables-restore` with `six`.
/// `theirs` are the ports that containers have on the server itself.
fn rules(
    settings: &AllowlistSettings,
    here: &[Network],
    theirs: &BTreeSet<(bool, u16)>,
    six: bool,
) -> String {
    let mut text = format!("*mangle\n:{HERE} - [0:0]\n:{CONTAINERS} - [0:0]\n");
    let mut add = |chain: &str, rule: &str| {
        text.push_str(&format!("-A {chain} {rule}\n"));
    };
    if settings.enabled {
        let open = |s: Service| settings.open.contains(&s);
        let private: &[&str] = if six { &PRIVATE_V6 } else { &PRIVATE };
        let private = private.iter().filter_map(|n| Network::parse(n).ok());
        let added = settings.networks.iter();
        let added = added.filter_map(|n| Network::parse(n).ok());
        let mut allowed: Vec<Network> = Vec::new();
        for n in private.chain(here.iter().copied()).chain(added) {
            if n.0.is_ipv6() == six && !allowed.contains(&n) {
                allowed.push(n);
            }
        }
        add(HERE, "-i lo -j RETURN");
        // What was let in, and the answers to what the server asked for.
        add(HERE, "-m conntrack --ctstate ESTABLISHED,RELATED -j RETURN");
        // Tailscale knows who is on the other side.
        add(HERE, "-i tailscale0 -j RETURN");
        // IPv6 does not work without it, and IPv4 badly.
        add(
            HERE,
            if six {
                "-p ipv6-icmp -j RETURN"
            } else {
                "-p icmp -j RETURN"
            },
        );
        // The address the server is given.
        add(
            HERE,
            if six {
                "-p udp --dport 546 -j RETURN"
            } else {
                "-p udp --dport 68 -j RETURN"
            },
        );
        // A virtual machine that asks the server for its first address has none
        // yet. Nobody is reached over the internet with that.
        if !six {
            add(HERE, "-s 0.0.0.0/32 -p udp --dport 67 -j RETURN");
        }
        // Tailscale's own packets, straight from another device of the user's:
        // it answers none it does not know the key of.
        add(HERE, "-p udp --dport 41641 -j RETURN");
        for n in &allowed {
            add(HERE, &format!("-s {n} -j RETURN"));
        }
        for s in Service::ALL.into_iter().filter(|s| open(*s)) {
            if !s.ports().is_empty() {
                add(
                    HERE,
                    &format!("-p tcp -m multiport --dports {} -j RETURN", s.ports()),
                );
            }
        }
        if open(Service::Containers) {
            for (udp, name) in [(false, "tcp"), (true, "udp")] {
                let ports = theirs.iter().filter(|(u, _)| *u == udp);
                let ports: Vec<String> = ports.map(|(_, p)| p.to_string()).collect();
                // A rule takes 15 at most.
                for some in ports.chunks(15) {
                    add(
                        HERE,
                        &format!(
                            "-p {name} -m multiport --dports {} -j RETURN",
                            some.join(",")
                        ),
                    );
                }
            }
        }
        add(HERE, "-j DROP");
        if !open(Service::Containers) {
            // Only what Docker sends to a container from outside: not what
            // the containers and machines ask for themselves.
            add(CONTAINERS, "-m conntrack ! --ctstate NEW -j RETURN");
            add(CONTAINERS, "-m conntrack ! --ctstate DNAT -j RETURN");
            add(CONTAINERS, "-i tailscale0 -j RETURN");
            for n in &allowed {
                add(CONTAINERS, &format!("-s {n} -j RETURN"));
            }
            add(CONTAINERS, "-j DROP");
        }
    }
    text.push_str("COMMIT\n");
    text
}

/// How many packets the chains dropped, from what `iptables -vnxL` says.
fn dropped(listing: &str) -> u64 {
    listing
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let packets = words.next()?.parse::<u64>().ok()?;
            (words.nth(1)? == "DROP").then_some(packets)
        })
        .sum()
}

impl Allowlist {
    /// With what is chosen kept in `config` (`None`: not managed).
    pub fn new(config: Option<PathBuf>) -> Allowlist {
        Allowlist::with_programs(config, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(config: Option<PathBuf>, programs: Box<dyn Programs>) -> Allowlist {
        Allowlist {
            config,
            programs,
            state: Mutex::default(),
        }
    }

    fn settings(&self) -> AllowlistSettings {
        self.config
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default()
    }

    /// How it is.
    pub fn info(&self) -> AllowlistInfo {
        if self.config.is_none() {
            return AllowlistInfo {
                unavailable: Some(NOT_MANAGED.into()),
                ..AllowlistInfo::default()
            };
        }
        let refused = ["iptables", "ip6tables"].iter().flat_map(|program| {
            [HERE, CONTAINERS].map(|chain| {
                let args = ["-w", "-t", "mangle", "-vnxL", chain];
                self.programs.run(program, &args).map_or(0, |l| dropped(&l))
            })
        });
        let refused = refused.sum();
        let state = self.state.lock().unwrap();
        AllowlistInfo {
            unavailable: None,
            settings: self.settings(),
            here: state.here.clone(),
            refused,
            error: state.error.clone(),
        }
    }

    /// The networks the server is in now.
    fn here(&self) -> Result<Vec<Network>, String> {
        let mut found = networks_here(&self.programs.run("ip", &["-j", "route"])?);
        // A system without IPv6 has none of these.
        if let Ok(six) = self.programs.run("ip", &["-j", "-6", "route"]) {
            found.extend(networks_here(&six));
        }
        Ok(found)
    }

    /// Writes the rules, and has the kernel use them.
    fn write(&self, rules: &[String; 2]) -> Result<(), String> {
        for (program, rules) in ["iptables", "ip6tables"].iter().zip(rules) {
            let file = PathBuf::from(format!("/run/paritas/{program}.rules"));
            self.programs.write(&file, rules)?;
            let file = file.display().to_string();
            let restore = format!("{program}-restore");
            // The chains named in the file are written anew at once, and no
            // others are touched.
            // Its own words end in where to find help.
            self.programs
                .run(&restore, &["-w", "--noflush", &file])
                .map_err(|e| {
                    let useless = |l: &&str| !l.contains("--help") && !l.contains("-h'");
                    let lines: Vec<&str> = e.lines().filter(useless).collect();
                    lines.join("; ")
                })?;
            for (from, chain) in [("INPUT", HERE), ("FORWARD", CONTAINERS)] {
                let rule = |what| ["-w", "-t", "mangle", what, from, "-j", chain];
                if self.programs.run(program, &rule("-C")).is_err() {
                    self.programs.run(program, &rule("-A"))?;
                }
            }
        }
        Ok(())
    }

    /// Brings the rules to what is chosen, if they differ or `again`. To be
    /// called every few seconds: the server's networks can change.
    pub fn keep(&self, again: bool) -> Option<String> {
        self.config.as_ref()?;
        let mut state = self.state.lock().unwrap();
        let settings = self.settings();
        let mut theirs = BTreeSet::new();
        if settings.enabled && settings.open.contains(&Service::Containers) {
            let sockets = self.programs.run("ss", &["-Hltunp"]).unwrap_or_default();
            theirs = container_ports(&sockets, &in_container);
        }
        let done = self.here().and_then(|here| {
            let wanted = [
                rules(&settings, &here, &theirs, false),
                rules(&settings, &here, &theirs, true),
            ];
            state.here = here.iter().map(Network::to_string).collect();
            // Somebody may have emptied the kernel's tables.
            let there = || {
                let save = ["iptables-save", "ip6tables-save"];
                save.iter().zip(&wanted).all(|(program, rules)| {
                    let saved = self.programs.run(program, &["-t", "mangle"]);
                    saved.is_ok_and(|s| in_use(rules, &s))
                })
            };
            if again || state.rules.as_ref() != Some(&wanted) || !there() {
                state.rules = None;
                self.write(&wanted)?;
                state.rules = Some(wanted);
            }
            Ok(())
        });
        let new = done.err();
        // Told of once.
        let told = new.clone().filter(|_| state.error.is_none());
        state.error = new;
        told
    }

    /// Changes who may reach the server.
    pub fn set(&self, mut settings: AllowlistSettings) -> Result<String, String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        settings.check()?;
        let text = serde_json::to_vec_pretty(&settings).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
        self.keep(true);
        if let Some(e) = &self.state.lock().unwrap().error {
            return Err(format!("it is kept, but not in use yet: {e}"));
        }
        Ok(if settings.enabled {
            "the allowlists are in use".into()
        } else {
            "the allowlists are off: everyone who finds the server can reach it".into()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Arc;

    const ROUTES: &str = r#"[
        {"dst":"default","gateway":"198.51.100.1","dev":"eth0","flags":[]},
        {"dst":"198.51.100.0/24","dev":"eth0","protocol":"kernel","scope":"link","flags":[]},
        {"dst":"172.17.0.0/16","dev":"docker0","scope":"link","flags":["linkdown"]},
        {"dst":"192.0.2.0/24","gateway":"198.51.100.2","dev":"eth0","flags":[]},
        {"dst":"0.0.0.0/1","dev":"eth1","flags":[]}]"#;
    const ROUTES_V6: &str = r#"[
        {"dst":"2001:db8:1:2::/64","dev":"eth0","protocol":"ra","flags":[]},
        {"dst":"fe80::/64","dev":"eth0","protocol":"kernel","flags":[]},
        {"type":"unreachable","dst":"2001:db8:9::/48","dev":"lo","flags":[]},
        {"dst":"default","gateway":"fe80::1","dev":"eth0","flags":[]}]"#;

    fn here() -> Vec<Network> {
        let mut all = networks_here(ROUTES);
        all.extend(networks_here(ROUTES_V6));
        all
    }

    /// DNAT is a state of a connection there, and no status: iptables takes none
    /// of the rules if one is wrong, and nothing is limited anew.
    #[test]
    fn containers_are_closed_with_rules_that_iptables_knows() {
        let settings = AllowlistSettings {
            open: Vec::new(),
            ..AllowlistSettings::default()
        };
        for six in [false, true] {
            let text = rules(&settings, &here(), &BTreeSet::new(), six);
            assert!(text.contains("-A PARITAS-APPS -m conntrack ! --ctstate DNAT -j RETURN\n"));
            assert!(!text.contains("ctstatus"));
            // The virtual machines get their addresses from the server.
            let asks = "-A PARITAS-HERE -s 0.0.0.0/32 -p udp --dport 67 -j RETURN\n";
            assert_eq!(text.contains(asks), !six);
            assert!(text.contains("-A PARITAS-APPS -j DROP\n"));
        }
    }

    #[test]
    fn networks() {
        let named = |t: &str| Network::parse(t).map(|n| n.to_string());
        assert_eq!(named("192.0.2.77/24").unwrap(), "192.0.2.0/24");
        assert_eq!(named("192.0.2.77").unwrap(), "192.0.2.77/32");
        assert_eq!(named("2001:DB8::1/48").unwrap(), "2001:db8::/48");
        assert_eq!(named("0.0.0.0/0").unwrap(), "0.0.0.0/0");
        for bad in [
            "",
            "x",
            "192.0.2.0/33",
            "192.0.2.0/",
            "192.0.2/24",
            "::/129",
            "::1 -j ACCEPT",
        ] {
            assert!(named(bad).is_err(), "{bad}");
        }
        let here: Vec<String> = here().iter().map(Network::to_string).collect();
        assert_eq!(here, ["198.51.100.0/24", "2001:db8:1:2::/64", "fe80::/64"]);
        assert!(networks_here("not json").is_empty());
    }

    #[test]
    fn who_is_let_in() {
        let here: Vec<String> = here().iter().map(Network::to_string).collect();
        let mut s = AllowlistSettings::default();
        let may =
            |s: &AllowlistSettings, a: &str| s.lets_in(Service::Web, a.parse().unwrap(), &here);
        for a in [
            "192.168.1.5",
            "::ffff:10.0.0.9",
            "198.51.100.9",
            "2001:db8:1:2::9",
            "fe80::1",
            "100.101.1.1",
            "::1",
        ] {
            assert!(may(&s, a), "{a}");
        }
        for a in ["203.0.113.5", "2001:db8:1:3::9", "::ffff:203.0.113.5"] {
            assert!(!may(&s, a), "{a}");
        }
        s.networks = vec![
            " 203.0.113.5 ".into(),
            String::new(),
            "203.0.113.5/32".into(),
        ];
        s.check().unwrap();
        assert_eq!(s.networks, ["203.0.113.5/32"]);
        assert!(may(&s, "203.0.113.5") && !may(&s, "203.0.113.6"));
        s.open = vec![Service::Web, Service::Web];
        s.check().unwrap();
        assert!(may(&s, "203.0.113.6") && s.open.len() == 1);
        s.networks = vec!["::/0".into()];
        assert!(s.check().unwrap_err().contains("everyone"));
        let off = AllowlistSettings {
            enabled: false,
            ..AllowlistSettings::default()
        };
        assert!(may(&off, "203.0.113.6"));
        // Settings of a server that had none: on, with the containers open.
        assert_eq!(
            serde_json::from_str::<AllowlistSettings>("{}").unwrap(),
            AllowlistSettings::default()
        );
    }

    #[test]
    fn the_rules() {
        let mut s = AllowlistSettings {
            networks: vec!["203.0.113.0/24".into(), "2001:db8:5::/48".into()],
            ..AllowlistSettings::default()
        };
        let four = rules(&s, &here(), &BTreeSet::new(), false);
        assert!(four.contains("-A PARITAS-HERE -s 198.51.100.0/24 -j RETURN\n"));
        assert!(four.contains("-s 203.0.113.0/24 ") && !four.contains("2001:"));
        assert!(!four.contains("--dports") && !four.contains("-A PARITAS-APPS"));
        assert!(four.ends_with("-A PARITAS-HERE -j DROP\nCOMMIT\n"));
        let six = rules(&s, &here(), &BTreeSet::new(), true);
        assert!(six.contains("-s 2001:db8:1:2::/64 ") && six.contains("-p ipv6-icmp "));
        assert!(!six.contains("198.51"));
        s.open = vec![Service::Ssh];
        let four = rules(&s, &here(), &BTreeSet::new(), false);
        assert!(four.contains("--dports 22 -j RETURN"));
        assert!(four.contains("-A PARITAS-APPS -j DROP"));
        s.enabled = false;
        let off = rules(&s, &here(), &BTreeSet::new(), false);
        assert_eq!(
            off,
            "*mangle\n:PARITAS-HERE - [0:0]\n:PARITAS-APPS - [0:0]\nCOMMIT\n"
        );
        let listing = "Chain PARITAS-HERE (1 references)\n    pkts      bytes target     prot opt in     out     source               destination\n       7      420 RETURN     0    --  lo     *       0.0.0.0/0            0.0.0.0/0\n      12      720 DROP       0    --  *      *       0.0.0.0/0            0.0.0.0/0\n";
        assert_eq!(dropped(listing), 12);
    }

    #[test]
    fn what_containers_have_open() {
        let sockets = r#"tcp LISTEN 0 4096 0.0.0.0:8443 0.0.0.0:* users:(("docker-proxy",pid=70,fd=7))
tcp LISTEN 0 4096 [::]:8443 [::]:* users:(("docker-proxy",pid=71,fd=7))
tcp LISTEN 0 128 *:8123 *:* users:(("python3",pid=500,fd=9))
tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=9,fd=3))
udp UNCONN 0 0 0.0.0.0:5353 0.0.0.0:* users:(("python3",pid=500,fd=11))
udp UNCONN 0 0 0.0.0.0:5353 0.0.0.0:* users:(("avahi-daemon",pid=8,fd=12))
udp UNCONN 0 0 0.0.0.0:1900 0.0.0.0:* users:(("python3",pid=500,fd=13))
udp UNCONN 0 0 0.0.0.0:49512 0.0.0.0:* users:(("python3",pid=500,fd=14))
tcp LISTEN 0 64 0.0.0.0:2049 0.0.0.0:*
"#;
        let found = container_ports(sockets, &|pid| pid == 500);
        let ports: Vec<_> = found.iter().copied().collect();
        assert_eq!(ports, [(false, 8123), (false, 8443), (true, 1900)]);
        let mut s = AllowlistSettings::default();
        let six = rules(&s, &here(), &found, true);
        assert!(six.contains("-p tcp -m multiport --dports 8123,8443 -j RETURN"));
        assert!(six.contains("-p udp -m multiport --dports 1900 -j RETURN"));
        s.open.clear();
        assert!(!rules(&s, &here(), &found, true).contains("8443"));
        let many: BTreeSet<(bool, u16)> = (1..=31).map(|p| (false, p)).collect();
        let open = rules(&AllowlistSettings::default(), &[], &many, false);
        assert_eq!(open.matches("--dports").count(), 3);
        // The kernel has them, or somebody emptied or left them.
        let saved = format!("-A INPUT -j PARITAS-HERE\n-A FORWARD -j PARITAS-APPS\n{open}");
        assert!(in_use(&open, &saved));
        assert!(!in_use(
            &open,
            &saved.replace("-A PARITAS-HERE -j DROP\n", "")
        ));
        assert!(!in_use(&open, &open) && !in_use(&open, ""));
    }

    struct Fake {
        ran: Arc<Mutex<Vec<String>>>,
        fails: Arc<Mutex<bool>>,
        /// The rules in the kernel, by the program that writes them.
        kernel: Arc<Mutex<BTreeMap<String, String>>>,
    }

    impl Programs for Fake {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            match (program, args.contains(&"-6")) {
                ("ip", false) => return Ok(ROUTES.into()),
                ("ip", true) => return Ok(ROUTES_V6.into()),
                ("ss", _) => return Ok(String::new()),
                _ => {}
            }
            if let Some(of) = program.strip_suffix("-save") {
                let rules = self.kernel.lock().unwrap().get(of).cloned();
                let rules = rules.unwrap_or_default();
                return Ok(format!(
                    "-A INPUT -j PARITAS-HERE\n-A FORWARD -j PARITAS-APPS\n{rules}"
                ));
            }
            let line = format!("{program} {}", args.join(" "));
            let mut ran = self.ran.lock().unwrap();
            if line.contains(" -C ") {
                let there = ran.contains(&line.replace(" -C ", " -A "));
                return there.then(String::new).ok_or_else(|| "no".into());
            }
            ran.push(line);
            if *self.fails.lock().unwrap() {
                return Err("no such table".into());
            }
            Ok(String::new())
        }
        fn write(&self, path: &Path, text: &str) -> Result<(), String> {
            let of = path.file_stem().unwrap().to_string_lossy().into_owned();
            self.kernel.lock().unwrap().insert(of, text.into());
            let line = format!("write {} {}", path.display(), text.len());
            self.ran.lock().unwrap().push(line);
            Ok(())
        }
        fn mounted(&self, _: &Path) -> bool {
            true
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
    }

    #[test]
    fn kept_in_use() {
        let dir = std::env::temp_dir().join(format!("paritas-allow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (ran, fails) = (Arc::<Mutex<Vec<String>>>::default(), Arc::default());
        let kernel = Arc::<Mutex<BTreeMap<String, String>>>::default();
        let fake = Fake {
            ran: Arc::clone(&ran),
            fails: Arc::clone(&fails),
            kernel: Arc::clone(&kernel),
        };
        let a = Allowlist::with_programs(Some(dir.join("allowlists.json")), Box::new(fake));
        assert_eq!(a.keep(false), None);
        let lines = ran.lock().unwrap().clone();
        let count = |w: &str| lines.iter().filter(|l| l.contains(w)).count();
        assert_eq!((count("-restore"), count(" -A ")), (2, 4), "{lines:?}");
        // Nothing to do as long as nothing changes; the chains are entered once.
        a.keep(false);
        assert_eq!(ran.lock().unwrap().len(), lines.len());
        a.keep(true);
        assert_eq!(
            ran.lock()
                .unwrap()
                .iter()
                .filter(|l| l.contains(" -A "))
                .count(),
            4
        );
        // Somebody empties the kernel's: they are put back.
        let restored = || {
            let ran = ran.lock().unwrap();
            ran.iter().filter(|l| l.contains("-restore")).count()
        };
        let before = restored();
        kernel.lock().unwrap().clear();
        a.keep(false);
        assert_eq!(restored(), before + 2);
        a.keep(false);
        assert_eq!(restored(), before + 2);
        let mut settings = a.info().settings;
        settings.enabled = false;
        assert!(a.set(settings.clone()).unwrap().contains("off"));
        assert!(!a.info().settings.enabled);
        // What does not work is told once, and tried again.
        *fails.lock().unwrap() = true;
        settings.enabled = true;
        assert!(a.set(settings).unwrap_err().contains("not in use yet"));
        assert_eq!(a.keep(false), None);
        assert!(a.info().error.is_some());
        *fails.lock().unwrap() = false;
        a.keep(false);
        assert_eq!(a.info().error, None);
        assert_eq!(
            Allowlist::default().info().unavailable.as_deref(),
            Some(NOT_MANAGED)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
