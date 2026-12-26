//! The system's own settings on the Paritas OS: host name, time zone,
//! network, SSH keys and root's password (see the OS guide,
//! https://github.com/ParitasStorage/ParitasOS/blob/main/docs/os.md).
//!
//! Each is kept on the USB stick, in the files the boot script
//! (`paritas-flash`) reads, and applied to the running system at once:
//!
//! | Setting | On the stick (`/boot/config/…`) | In the system |
//! | --- | --- | --- |
//! | host name | `hostname` | `/etc/hostname`, `/etc/hosts`, the kernel |
//! | time zone | `timezone` | `/etc/localtime`, `/etc/timezone` |
//! | network | `network/10-paritas.network` (absent: DHCP), and for VLANs `11-paritas-…` and `12-paritas-…` | `/etc/systemd/network/`, then `networkctl` |
//! | SSH keys | `ssh/authorized_keys` | `/root/.ssh/authorized_keys` |
//! | root's password | `users/root` (its hash) | `/etc/shadow` |
//!
//! Elsewhere (a Debian system running Paritas, the dev VM) the system is
//! set up with its own tools: the settings are shown but not changed.
//!
//! A network change could leave the server out of reach (a wrong address
//! or gateway on a box with no screen), so it is applied to the running
//! system only, and kept on the stick once confirmed ([`confirm_network`])
//! from wherever the server can still be reached. Not confirmed within
//! [`CONFIRM_SECS`], it is undone ([`network_due`]); a server that restarts
//! meanwhile undoes it at its start ([`settle_network`]), and a reboot
//! starts from the stick's settings anyway.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::IpAddr;

/// The stick's settings folder, as mounted by the Paritas OS.
pub const STICK: &str = "/boot/config";
/// The file the Paritas OS writes when the image is built.
pub const RELEASE: &str = "/etc/paritas-release";
/// The network file Paritas writes; it comes before the default
/// (`80-wired.network`: DHCP on every wired interface).
pub const NETWORK_FILE: &str = "10-paritas.network";
/// Where time zones are.
pub const ZONEINFO: &str = "/usr/share/zoneinfo";

/// How the server gets its address.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode")]
pub enum Network {
    /// DHCP on every wired interface (the default).
    #[default]
    Dhcp,
    /// A fixed address on one interface; the others keep DHCP.
    Static {
        /// The interface, such as `enp2s0`.
        interface: String,
        /// The address and prefix length, such as `192.168.1.10/24`.
        address: String,
        /// The default gateway, if any.
        #[serde(default)]
        gateway: Option<String>,
        /// DNS servers.
        #[serde(default)]
        dns: Vec<String>,
    },
}

/// The network settings: how the server gets its address, and its VLANs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Networks {
    /// The addresses of its interfaces, untagged.
    #[serde(flatten)]
    pub main: Network,
    /// The VLANs (802.1Q) it is on, over its interfaces, whose ports on the
    /// switch are then trunks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vlans: Vec<Vlan>,
}

/// A VLAN the server is on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vlan {
    /// The interface its tagged traffic goes through.
    pub interface: String,
    /// Its ID, 1 to 4094.
    pub id: u16,
    /// The server's address on it.
    #[serde(flatten)]
    pub address: VlanAddress,
}

/// The server's address on a VLAN.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode")]
pub enum VlanAddress {
    /// None: only virtual machines and containers are on it.
    #[default]
    None,
    /// By DHCP.
    Dhcp,
    /// A fixed one.
    Static {
        /// The address and prefix length.
        address: String,
        /// A router there, used when the untagged network has none.
        #[serde(default)]
        gateway: Option<String>,
        /// DNS servers.
        #[serde(default)]
        dns: Vec<String>,
    },
}

impl Vlan {
    /// The name of its own interface.
    pub fn name(&self) -> String {
        vlan_name(&self.interface, self.id)
    }

    /// Reads one as the command line takes it: `enp2s0.20` (no address),
    /// `enp2s0.20=dhcp`, or
    /// `enp2s0.20=192.168.20.5/24,gateway=192.168.20.1,dns=192.168.20.1`.
    pub fn parse(words: &str) -> Result<Vlan, String> {
        let (at, address) = words.split_once('=').unwrap_or((words, "none"));
        let bad = || format!("{at:?}: give the interface and the VLAN's ID, such as enp2s0.20");
        let (interface, id) = at.rsplit_once('.').ok_or_else(bad)?;
        let address = match address {
            "none" => VlanAddress::None,
            "dhcp" => VlanAddress::Dhcp,
            fixed => {
                let mut parts = fixed.split(',');
                let address = parts.next().unwrap_or_default().to_string();
                let (mut gateway, mut dns) = (None, Vec::new());
                for part in parts {
                    match part.split_once('=') {
                        Some(("gateway", v)) => gateway = Some(v.to_string()),
                        Some(("dns", v)) => dns.push(v.to_string()),
                        _ => return Err(format!("{part:?}: not gateway=ADDRESS or dns=ADDRESS")),
                    }
                }
                VlanAddress::Static {
                    address,
                    gateway,
                    dns,
                }
            }
        };
        Ok(Vlan {
            interface: interface.into(),
            id: id.parse().map_err(|_| bad())?,
            address,
        })
    }
}

/// The name of the interface for VLAN `id` over `interface`: `enp2s0.20`.
/// The kernel takes 15 characters: of a longer one the end is kept, which
/// for those named by their MAC address (`enx…`) is what tells them apart.
pub fn vlan_name(interface: &str, id: u16) -> String {
    let whole = format!("{interface}.{id}");
    if whole.len() <= 15 {
        return whole;
    }
    let keep = 14 - id.to_string().len() - 1;
    format!("v{}.{id}", &interface[interface.len() - keep..])
}

/// Checks a VLAN's ID.
pub fn check_vlan_id(id: u16) -> Result<(), String> {
    if (1..=4094).contains(&id) {
        Ok(())
    } else {
        Err(format!("VLAN {id}: IDs go from 1 to 4094"))
    }
}

/// How long a network change waits to be confirmed before it is undone.
pub const CONFIRM_SECS: u64 = 120;

/// A network change in effect but not yet confirmed: undone at `until`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingNetwork {
    /// The settings it goes back to (those on the stick).
    pub old: Networks,
    /// The settings in effect.
    pub new: Networks,
    /// When it is undone, in seconds since 1970.
    pub until: u64,
}

/// The settings that can be changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemSettings {
    /// The host name (also its name on the network: `<name>.local`).
    pub hostname: String,
    /// The time zone, such as `Europe/London` or `UTC`.
    pub timezone: String,
    /// The time servers its clock is set by; Debian's if none is named.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_servers: Vec<String>,
    /// Options for the kernel beside Paritas' own, for hardware that needs
    /// them, such as `usb-storage.quirks=152d:0578:u`; empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kernel_options: String,
    /// How it gets its address, and its VLANs.
    pub network: Networks,
    /// Public keys that may log in as root over SSH, one per entry.
    pub ssh_keys: Vec<String>,
}

/// A network interface, as found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interface {
    /// Its name, such as `enp2s0`.
    pub name: String,
    /// Its MAC address.
    pub mac: String,
    /// Whether a cable is connected and the link up.
    pub up: bool,
    /// Its addresses, with prefix lengths.
    pub addresses: Vec<String>,
    /// The router its default route goes through, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
    /// For a VLAN's: its ID, and the interface it is over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlan: Option<VlanOf>,
}

/// What a VLAN's interface is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VlanOf {
    /// The VLAN's ID.
    pub id: u16,
    /// The interface its tagged traffic goes through.
    pub interface: String,
}

/// The system's settings and state, as shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemInfo {
    /// Whether the Paritas OS manages this system, so that the settings
    /// can be changed here.
    pub managed: bool,
    /// The Paritas OS release, if it is one.
    pub version: Option<String>,
    /// The settings.
    pub settings: SystemSettings,
    /// Whether the kernel options chosen are in use, if there are any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_options_state: Option<crate::update::OptionsState>,
    /// Whether root has a password (otherwise the console logs in without
    /// one).
    pub root_password_set: bool,
    /// The wired network interfaces.
    pub interfaces: Vec<Interface>,
    /// The time zones to choose from.
    pub timezones: Vec<String>,
    /// The system clock when this was read, in seconds since 1970.
    #[serde(default)]
    pub time: u64,
    /// Whether NTP keeps the clock right (then it cannot be set by hand).
    #[serde(default)]
    pub clock_synced: bool,
    /// A network change waiting to be confirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_network: Option<PendingNetwork>,
}

/// The earliest and latest times the clock may be set to: from 2025 to 2100.
pub const CLOCK_RANGE: std::ops::RangeInclusive<u64> = 1_735_689_600..=4_102_444_800;

/// Where systemd-timesyncd is told of the time servers chosen. The stick's
/// `timeservers` has them, one per line, for the next start.
pub const TIMESYNC: &str = "/etc/systemd/timesyncd.conf.d/paritas.conf";

/// The most time servers that can be chosen.
pub const MAX_TIME_SERVERS: usize = 4;

/// The most characters kernel options can have (GRUB keeps them in a block
/// of 1024 bytes, with other things).
pub const MAX_KERNEL_OPTIONS: usize = 512;

/// Checks options for the kernel, and gives them with one space between two.
/// Not taken: characters the boot menu gives a meaning of its own, and
/// options that Paritas starts by.
pub fn check_kernel_options(text: &str) -> Result<String, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    for word in &words {
        let odd = |c: char| !c.is_ascii_alphanumeric() && !"._,:;=/+@%-".contains(c);
        if let Some(c) = word.chars().find(|c| odd(*c) || *c == ';') {
            return Err(format!("{word:?}: {c:?} cannot be in a kernel option"));
        }
        let name = word.split('=').next().unwrap_or("");
        let ours = [
            "boot",
            "toram",
            "root",
            "init",
            "rdinit",
            "panic",
            "initrd",
            "BOOT_IMAGE",
        ];
        if ours.contains(&name)
            || ["paritas.", "live-", "systemd.machine_id"]
                .iter()
                .any(|p| name.starts_with(p))
        {
            return Err(format!("{name} cannot be set: Paritas starts by it"));
        }
        if name.is_empty() || name.starts_with('-') {
            return Err(format!("{word:?} is not a kernel option"));
        }
    }
    let text = words.join(" ");
    if text.len() > MAX_KERNEL_OPTIONS {
        return Err(format!(
            "kernel options can have at most {MAX_KERNEL_OPTIONS} characters"
        ));
    }
    Ok(text)
}

/// The settings of systemd-timesyncd for `servers`: these only, or the usual
/// ones if there is none.
pub fn timesync_conf(servers: &[String]) -> String {
    if servers.is_empty() {
        return "[Time]\n".into();
    }
    format!("[Time]\nNTP={}\nFallbackNTP=\n", servers.join(" "))
}

/// Checks a time server: a host name or an address.
pub fn check_time_server(server: &str) -> Result<(), String> {
    let name = |s: &str| {
        s.len() <= 253
            && s.split('.').all(|part| {
                (1..=63).contains(&part.len())
                    && !part.starts_with('-')
                    && !part.ends_with('-')
                    && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
    };
    if server.parse::<std::net::IpAddr>().is_ok() || name(server) {
        return Ok(());
    }
    Err(format!(
        "{server:?} is not a time server: give its name, such as pool.ntp.org, or its address"
    ))
}

/// Refusal off the Paritas OS.
pub const NOT_MANAGED: &str =
    "this system is not running the Paritas OS: set it up with its own tools";

/// Checks a host name: a DNS label (letters, digits and `-`, up to 63, not
/// starting or ending with `-`).
pub fn check_hostname(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 63
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{name:?} is not a valid host name: use letters, digits and -, up to 63, \
             not starting or ending with -"
        ))
    }
}

/// Checks the form of a time zone name (that it exists is checked
/// against the system's zone files).
pub fn check_timezone_name(zone: &str) -> Result<(), String> {
    let ok = !zone.is_empty()
        && zone.len() <= 64
        && zone
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
        && zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(format!("{zone:?} is not a time zone"))
    }
}

/// Checks an `address/prefix`.
fn check_cidr(cidr: &str) -> Result<(), String> {
    let bad =
        || format!("{cidr:?} is not an address with a prefix length, such as 192.168.1.10/24");
    let (ip, prefix) = cidr.split_once('/').ok_or_else(bad)?;
    let ip: IpAddr = ip.parse().map_err(|_| bad())?;
    let prefix: u8 = prefix.parse().map_err(|_| bad())?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    if prefix == 0 || prefix > max || ip.is_unspecified() || ip.is_multicast() {
        return Err(bad());
    }
    Ok(())
}

fn check_ip(what: &str, ip: &str) -> Result<IpAddr, String> {
    ip.parse()
        .map_err(|_| format!("{ip:?} is not an IP address ({what})"))
}

/// Checks an interface name (as the kernel allows).
pub(crate) fn check_interface(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() < 16
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(format!("{name:?} is not an interface name"))
    }
}

/// Checks one SSH public key line: `<type> <base64> [comment]`.
pub fn check_ssh_key(key: &str) -> Result<(), String> {
    const TYPES: [&str; 6] = [
        "ssh-ed25519",
        "ssh-rsa",
        "ecdsa-sha2-nistp256",
        "ecdsa-sha2-nistp384",
        "ecdsa-sha2-nistp521",
        "ssh-dss",
    ];
    // Security keys (FIDO): OpenSSH names them with its own suffix.
    const SECURITY_KEY_TYPES: [&str; 2] = ["sk-ssh-ed25519", "sk-ecdsa-sha2-nistp256"];
    const OPENSSH_SUFFIX: &str = "@openssh.com";
    let short = || key.chars().take(40).collect::<String>();
    if key.contains(['\n', '\r', '\0']) {
        return Err(format!("an SSH key must be one line: {}…", short()));
    }
    let mut parts = key.split_whitespace();
    let (Some(kind), Some(blob)) = (parts.next(), parts.next()) else {
        return Err(format!("not an SSH public key: {}", short()));
    };
    let security_key = kind
        .strip_suffix(OPENSSH_SUFFIX)
        .is_some_and(|base| SECURITY_KEY_TYPES.contains(&base));
    if !TYPES.contains(&kind) && !security_key {
        return Err(format!(
            "not an SSH public key (type {kind:?}; options before the key are not supported): {}",
            short()
        ));
    }
    if blob.len() < 32
        || !blob
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
    {
        return Err(format!("not an SSH public key (bad key data): {}", short()));
    }
    Ok(())
}

/// The SSH keys in an `authorized_keys` file: its non-blank lines that are
/// not comments.
pub fn keys_in(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

/// Checks settings before they are applied, and tidies them (trims, drops
/// blank keys).
pub fn check(settings: &mut SystemSettings) -> Result<(), String> {
    settings.hostname = settings.hostname.trim().to_string();
    settings.timezone = settings.timezone.trim().to_string();
    check_hostname(&settings.hostname)?;
    check_timezone_name(&settings.timezone)?;
    settings.time_servers = settings
        .time_servers
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if settings.time_servers.len() > MAX_TIME_SERVERS {
        return Err(format!(
            "at most {MAX_TIME_SERVERS} time servers can be named"
        ));
    }
    for server in &settings.time_servers {
        check_time_server(server)?;
    }
    settings.kernel_options = check_kernel_options(&settings.kernel_options)?;
    if let Network::Static {
        interface,
        address,
        gateway,
        dns,
    } = &mut settings.network.main
    {
        *interface = interface.trim().to_string();
        check_interface(interface)?;
        check_fixed(address, gateway, dns)?;
    }
    check_vlans(&mut settings.network)?;
    settings.ssh_keys = settings
        .ssh_keys
        .iter()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    for key in &settings.ssh_keys {
        check_ssh_key(key)?;
    }
    Ok(())
}

/// Checks, and tidies, a fixed address with what goes with it.
fn check_fixed(
    address: &mut String,
    gateway: &mut Option<String>,
    dns: &mut Vec<String>,
) -> Result<(), String> {
    *address = address.trim().to_string();
    check_cidr(address)?;
    *gateway = gateway
        .take()
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty());
    if let Some(g) = gateway {
        check_ip("gateway", g)?;
    }
    dns.iter_mut().for_each(|d| *d = d.trim().to_string());
    dns.retain(|d| !d.is_empty());
    for d in dns.iter() {
        check_ip("DNS server", d)?;
    }
    Ok(())
}

fn check_vlans(network: &mut Networks) -> Result<(), String> {
    const MOST: usize = 64;
    if network.vlans.len() > MOST {
        return Err(format!("at most {MOST} VLANs"));
    }
    let mut names = Vec::new();
    for v in &mut network.vlans {
        v.interface = v.interface.trim().to_string();
        check_interface(&v.interface)?;
        check_vlan_id(v.id)?;
        if let VlanAddress::Static {
            address,
            gateway,
            dns,
        } = &mut v.address
        {
            check_fixed(address, gateway, dns).map_err(|e| format!("VLAN {}: {e}", v.id))?;
        }
        let name = v.name();
        if names.contains(&name) {
            return Err(format!("VLAN {} on {} is given twice", v.id, v.interface));
        }
        names.push(name);
    }
    // One over another's would be tagged twice (802.1ad), which few mean.
    let over = network.vlans.iter().map(|v| &v.interface);
    let fixed = match &network.main {
        Network::Static { interface, .. } => Some(interface),
        Network::Dhcp => None,
    };
    if let Some(i) = over.chain(fixed).find(|i| names.contains(i)) {
        return Err(format!(
            "{i} is a VLAN's own interface: use the one it is over"
        ));
    }
    Ok(())
}

/// Whether a file in systemd-networkd's folder is written by Paritas.
#[cfg(any(test, target_os = "linux"))]
fn is_ours(file: &str) -> bool {
    // On the stick, each has a copy beside it (see [`crate::record`]).
    !file.ends_with(".tmp")
        && (file == NETWORK_FILE
            || file.starts_with("11-paritas-")
            || file.starts_with("12-paritas-"))
}

/// The metric of the routes over VLANs: above that of systemd-networkd's
/// others (1024), so that the untagged network's router is used if there
/// is one.
const VLAN_METRIC: u32 = 2048;

/// What starts the line that says what a VLAN's file is for.
const VLAN_MARK: &str = "# paritas-vlan: ";

/// The systemd-networkd files for the network settings, by name.
pub fn network_files(network: &Networks) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    // Which interface carries which VLANs is said in that interface's file.
    let mut over: BTreeMap<&str, String> = BTreeMap::new();
    for v in &network.vlans {
        *over.entry(&v.interface).or_default() += &format!("VLAN={}\n", v.name());
    }
    if let (Some(text), Network::Static { interface, .. }) =
        (network_file(&network.main), &network.main)
    {
        let vlans = over.remove(interface.as_str()).unwrap_or_default();
        files.insert(NETWORK_FILE.to_string(), text + &vlans);
    }
    for (interface, vlans) in over {
        // As the default (80-wired.network), whose place it takes.
        files.insert(
            format!("11-paritas-{interface}.network"),
            format!(
                "# Written by Paritas: an interface with VLANs.\n\
                 [Match]\nName={interface}\n\n[Network]\nDHCP=yes\nLinkLocalAddressing=yes\n\
                 MulticastDNS=no\n{vlans}\n[DHCPv4]\nClientIdentifier=mac\n\n\
                 [DHCPv6]\nDUIDType=link-layer\n"
            ),
        );
    }
    for v in &network.vlans {
        let name = v.name();
        files.insert(
            format!("12-paritas-{name}.netdev"),
            format!(
                "# Written by Paritas.\n[NetDev]\nName={name}\nKind=vlan\n\n[VLAN]\nId={}\n",
                v.id
            ),
        );
        let address = match &v.address {
            VlanAddress::None => "LinkLocalAddressing=no\nIPv6AcceptRA=no\n".to_string(),
            VlanAddress::Dhcp => format!(
                "DHCP=yes\nMulticastDNS=no\n\n[DHCPv4]\nClientIdentifier=mac\n\
                 RouteMetric={VLAN_METRIC}\n\n[DHCPv6]\nDUIDType=link-layer\n\n\
                 [IPv6AcceptRA]\nRouteMetric={VLAN_METRIC}\n"
            ),
            VlanAddress::Static {
                address,
                gateway,
                dns,
            } => {
                let mut text = format!("Address={address}\n");
                for d in dns {
                    text += &format!("DNS={d}\n");
                }
                text += &format!("\n[IPv6AcceptRA]\nRouteMetric={VLAN_METRIC}\n");
                if let Some(g) = gateway {
                    text += &format!("\n[Route]\nGateway={g}\nMetric={VLAN_METRIC}\n");
                }
                text
            }
        };
        files.insert(
            format!("12-paritas-{name}.network"),
            format!(
                "# Written by Paritas (the web page, or `paritas system set`), which reads the\n\
                 # next line back.\n{VLAN_MARK}{}\n[Match]\nName={name}\n\n\
                 [Link]\nRequiredForOnline=no\n\n[Network]\n{address}",
                serde_json::to_string(v).expect("serialises")
            ),
        );
    }
    files
}

/// The network settings in files written by [`network_files`].
pub fn parse_network_files(files: &BTreeMap<String, String>) -> Networks {
    let mut vlans: Vec<Vlan> = files
        .iter()
        .filter(|(name, _)| name.starts_with("12-paritas-"))
        .filter_map(|(_, text)| {
            let line = text.lines().find_map(|l| l.strip_prefix(VLAN_MARK))?;
            serde_json::from_str(line).ok()
        })
        .collect();
    vlans.sort_by(|a, b| (&a.interface, a.id).cmp(&(&b.interface, b.id)));
    Networks {
        main: files
            .get(NETWORK_FILE)
            .map(|t| parse_network_file(t))
            .unwrap_or_default(),
        vlans,
    }
}

/// The systemd-networkd file for a network setting (None for DHCP, which
/// the default file covers).
pub fn network_file(network: &Network) -> Option<String> {
    let Network::Static {
        interface,
        address,
        gateway,
        dns,
    } = network
    else {
        return None;
    };
    let mut text = format!(
        "# Written by Paritas (the web page, or `paritas system set`).\n\
         [Match]\nName={interface}\n\n[Network]\nAddress={address}\n"
    );
    if let Some(g) = gateway {
        text += &format!("Gateway={g}\n");
    }
    for d in dns {
        text += &format!("DNS={d}\n");
    }
    // Without a gateway or DNS of its own, the interface still takes
    // IPv6 router advertisements, as with DHCP.
    text += "IPv6AcceptRA=yes\n";
    Some(text)
}

/// The network setting in a file written by [`network_file`] (DHCP if it
/// cannot be read as one).
pub fn parse_network_file(text: &str) -> Network {
    let mut interface = None;
    let mut address = None;
    let mut gateway = None;
    let mut dns = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().to_string();
        match key.trim() {
            "Name" => interface = Some(value),
            "Address" => address = Some(value),
            "Gateway" => gateway = Some(value),
            "DNS" => dns.push(value),
            _ => {}
        }
    }
    match (interface, address) {
        (Some(interface), Some(address)) => Network::Static {
            interface,
            address,
            gateway,
            dns,
        },
        _ => Network::Dhcp,
    }
}

/// The wired interfaces, and their VLANs', in `ip -d -j address show`
/// output (not loopback, bridges or virtual ones other tools add, which
/// have no `link_type` ether or have a `linkinfo`).
pub fn interfaces_in(ip_json: &str) -> Vec<Interface> {
    let Ok(serde_json::Value::Array(links)) = serde_json::from_str(ip_json) else {
        return Vec::new();
    };
    let mut found: Vec<Interface> = links
        .iter()
        .filter(|l| {
            l["link_type"] == "ether"
                && (l.get("linkinfo").is_none() || l["linkinfo"]["info_kind"] == "vlan")
        })
        .map(|l| Interface {
            name: l["ifname"].as_str().unwrap_or("").to_string(),
            mac: l["address"].as_str().unwrap_or("").to_string(),
            up: l["operstate"] == "UP",
            addresses: l["addr_info"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|a| a["scope"] != "link")
                .filter_map(|a| {
                    Some(format!(
                        "{}/{}",
                        a["local"].as_str()?,
                        a["prefixlen"].as_u64()?
                    ))
                })
                .collect(),
            gateway: None,
            vlan: l["linkinfo"]["info_data"]["id"].as_u64().and_then(|id| {
                Some(VlanOf {
                    id: u16::try_from(id).ok()?,
                    interface: l["link"].as_str()?.to_string(),
                })
            }),
        })
        .filter(|i| !i.name.is_empty())
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// Each interface's default gateway, in `ip -j route show default` output
/// (the first listed, which has the lowest metric).
pub fn gateways_in(routes_json: &str) -> Vec<(String, String)> {
    let Ok(serde_json::Value::Array(routes)) = serde_json::from_str(routes_json) else {
        return Vec::new();
    };
    let mut found: Vec<(String, String)> = Vec::new();
    for r in &routes {
        if let (Some(dev), Some(gateway)) = (r["dev"].as_str(), r["gateway"].as_str()) {
            if !found.iter().any(|(d, _)| d == dev) {
                found.push((dev.into(), gateway.into()));
            }
        }
    }
    found
}

/// Whether a path under the zone files is a time zone to offer: the
/// regions' zones and `UTC`, not the old aliases (`US/Eastern`, `posix/…`).
pub fn offered_zone(zone: &str) -> bool {
    const REGIONS: [&str; 10] = [
        "Africa",
        "America",
        "Antarctica",
        "Arctic",
        "Asia",
        "Atlantic",
        "Australia",
        "Europe",
        "Indian",
        "Pacific",
    ];
    zone == "UTC"
        || zone
            .split_once('/')
            .is_some_and(|(region, _)| REGIONS.contains(&region))
}

/// Updates the `127.0.1.1` line of a hosts file for a new host name.
pub fn hosts_with(hosts: &str, name: &str) -> String {
    let mut found = false;
    let mut out: String = hosts
        .lines()
        .map(|l| {
            if l.split_whitespace().next() == Some("127.0.1.1") {
                found = true;
                format!("127.0.1.1\t{name}\n")
            } else {
                format!("{l}\n")
            }
        })
        .collect();
    if !found {
        out += &format!("127.0.1.1\t{name}\n");
    }
    out
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use crate::shares::host_path;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    fn stick(rel: &str) -> PathBuf {
        host_path(&Path::new(STICK).join(rel))
    }

    fn host(path: &str) -> PathBuf {
        host_path(Path::new(path))
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// Writes a file of the system's, or a setting on the stick, which a power
    /// cut must not lose (see [`crate::record`]).
    fn write(path: &Path, text: &str, mode: u32) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;
        let fail = |e: std::io::Error| format!("{}: {e}", path.display());
        if path.starts_with(stick("")) {
            return crate::record::save(path, text.as_bytes()).map_err(fail);
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let tmp = path.with_extension("paritas-new");
        std::fs::write(&tmp, text).map_err(fail)?;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
        std::fs::rename(&tmp, path).map_err(fail)
    }

    fn remove(path: &Path) -> Result<(), String> {
        let done = crate::record::remove(path);
        done.map(drop)
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Runs a program in the host's mount namespace.
    fn host_run(program: &str, args: &[&str]) -> Result<(), String> {
        let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
        crate::fs::host_run(program, &args)
    }

    /// Whether the Paritas OS manages this system: its release file and
    /// the stick's settings folder are there.
    pub fn managed() -> bool {
        host(RELEASE).is_file() && host_path(Path::new(STICK)).is_dir()
    }

    fn timezone() -> String {
        let zone = read(&host("/etc/timezone")).trim().to_string();
        if !zone.is_empty() {
            return zone;
        }
        std::fs::read_link(host("/etc/localtime"))
            .ok()
            .and_then(|t| {
                t.strip_prefix(ZONEINFO)
                    .ok()
                    .map(|z| z.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "UTC".into())
    }

    fn timezones() -> Vec<String> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let Ok(rel) = path.strip_prefix(base) else {
                    continue;
                };
                let rel = rel.to_string_lossy().into_owned();
                if path.is_dir() {
                    if rel.split('/').count() < 3 {
                        walk(base, &path, out);
                    }
                } else if offered_zone(&rel) {
                    out.push(rel);
                }
            }
        }
        let base = host(ZONEINFO);
        let mut zones = Vec::new();
        walk(&base, &base, &mut zones);
        zones.sort();
        zones
    }

    fn interfaces() -> Vec<Interface> {
        // With details (-d), so that virtual links (Docker's bridges and
        // veths, VLANs) say what they are, in their linkinfo.
        let ip = |args: &[&str]| {
            Command::new("ip")
                .args(args)
                .stdin(Stdio::null())
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default()
        };
        let mut found = interfaces_in(&ip(&["-d", "-j", "address", "show"]));
        for (dev, gateway) in gateways_in(&ip(&["-j", "route", "show", "default"])) {
            if let Some(i) = found.iter_mut().find(|i| i.name == dev) {
                i.gateway = Some(gateway);
            }
        }
        found
    }

    fn clock_synced() -> bool {
        host("/run/systemd/timesync/synchronized").exists()
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    /// Sets the system clock, and leaves a file on the stick written at
    /// that time, so the clock is moved forward to it at the next boot
    /// (`paritas-flash`) if it is behind again.
    pub fn set_clock(time: u64) -> Result<String, String> {
        if !managed() {
            return Err(NOT_MANAGED.into());
        }
        if clock_synced() {
            return Err("NTP keeps the clock right: it cannot be set by hand".into());
        }
        if !CLOCK_RANGE.contains(&time) {
            return Err(format!("{time} is not a time to set the clock to"));
        }
        let ts = libc::timespec {
            tv_sec: time as libc::time_t,
            tv_nsec: 0,
        };
        // SAFETY: a valid timespec, read only.
        if unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &ts) } != 0 {
            return Err(format!(
                "cannot set the clock: {}",
                std::io::Error::last_os_error()
            ));
        }
        write(&stick("state/clock"), &format!("{time}\n"), 0o600)?;
        let mut said = format!("clock set to {}", crate::notify::format_time(time));
        // The board's own, which runs on while the server is off. With NTP
        // the kernel sets it by itself.
        if let Err(e) = set_hardware_clock(&host("/dev/rtc0"), time) {
            said += &format!(
                "; the hardware clock could not be set, so it may be behind at the next start: {e}"
            );
        }
        Ok(said)
    }

    /// The kernel's `struct rtc_time`: a `struct tm` without its zone.
    #[repr(C)]
    struct RtcTime {
        fields: [libc::c_int; 9],
    }

    /// `RTC_SET_TIME`: `_IOW('p', 0x0a, struct rtc_time)`.
    const RTC_SET_TIME: libc::Ioctl =
        (1 << 30 | (size_of::<RtcTime>() << 16) | ((b'p' as usize) << 8) | 0x0a) as libc::Ioctl;

    /// `time` as the hardware clock takes it, in UTC: second, minute, hour,
    /// day, month from 0, year from 1900; the rest is not used.
    fn rtc_time(time: u64) -> RtcTime {
        let (days, second) = (time / 86400, (time % 86400) as libc::c_int);
        // The civil date of a day (Howard Hinnant's `civil_from_days`), for
        // days since 1970 only.
        let z = days + 719_468;
        let (era, doe) = (z / 146_097, z % 146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + u64::from(month <= 2);
        RtcTime {
            fields: [
                second % 60,
                second / 60 % 60,
                second / 3600,
                (doy - (153 * mp + 2) / 5 + 1) as libc::c_int,
                month as libc::c_int - 1,
                year as libc::c_int - 1900,
                0,
                0,
                0,
            ],
        }
    }

    fn set_hardware_clock(device: &Path, time: u64) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        let clock = std::fs::File::open(device)?;
        let time = rtc_time(time);
        // SAFETY: the kernel reads a `struct rtc_time`, which `time` is.
        if unsafe { libc::ioctl(clock.as_raw_fd(), RTC_SET_TIME, &raw const time) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn root_password_set() -> bool {
        read(&host("/etc/shadow"))
            .lines()
            .find_map(|l| l.strip_prefix("root:"))
            .and_then(|rest| rest.split(':').next())
            .is_some_and(|hash| !hash.is_empty() && !hash.starts_with(['!', '*']))
    }

    /// The settings, as in effect now.
    pub fn info() -> SystemInfo {
        let managed = managed();
        let hostname = read(&host("/etc/hostname")).trim().to_string();
        let network = parse_network_files(&files_in(&running_network()));
        let ssh_keys = keys_in(&read(&host("/root/.ssh/authorized_keys")));
        let version = read(&host(RELEASE))
            .lines()
            .find_map(|l| l.strip_prefix("PARITAS_VERSION="))
            .map(String::from);
        let (kernel_options, kernel_options_state) = crate::update::kernel_options(&stick(".."));
        SystemInfo {
            managed,
            version,
            settings: SystemSettings {
                hostname,
                timezone: timezone(),
                time_servers: read(&stick("timeservers"))
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect(),
                kernel_options,
                network,
                ssh_keys,
            },
            kernel_options_state,
            root_password_set: root_password_set(),
            interfaces: interfaces(),
            timezones: timezones(),
            time: now(),
            clock_synced: clock_synced(),
            pending_network: waiting(&PENDING.lock().unwrap()).ok(),
        }
    }

    /// The network change waiting to be confirmed.
    static PENDING: std::sync::Mutex<Option<PendingNetwork>> = std::sync::Mutex::new(None);

    fn running_network() -> PathBuf {
        host("/etc/systemd/network")
    }

    fn stick_network() -> PathBuf {
        stick("network")
    }

    /// Paritas' network files in `dir`, by name.
    fn files_in(dir: &Path) -> BTreeMap<String, String> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
            .filter(|(name, _)| is_ours(name))
            .map(|(name, path)| (name, read(&path)))
            .collect()
    }

    /// Makes those `files`, writing only what differs.
    fn write_files(dir: &Path, files: &BTreeMap<String, String>) -> Result<(), String> {
        let there = files_in(dir);
        for (name, text) in files.iter().filter(|(n, t)| there.get(*n) != Some(*t)) {
            write(&dir.join(name), text, 0o644)?;
        }
        for name in there.keys().filter(|n| !files.contains_key(*n)) {
            remove(&dir.join(name))?;
        }
        Ok(())
    }

    /// The interfaces over `name` in this system: virtual machines' links.
    fn links_over(name: &str) -> Vec<String> {
        let out = Command::new("ip")
            .args(["-j", "link", "show"])
            .stdin(Stdio::null())
            .output()
            .map(|o| o.stdout)
            .unwrap_or_default();
        serde_json::from_slice::<Vec<serde_json::Value>>(&out)
            .unwrap_or_default()
            .iter()
            .filter(|l| l["link"] == name)
            .filter_map(|l| Some(l["ifname"].as_str()?.to_string()))
            .collect()
    }

    /// The VLANs `old` has and `new` has not: their interfaces go.
    fn gone(old: &Networks, new: &Networks) -> Vec<String> {
        let kept: Vec<String> = new.vlans.iter().map(Vlan::name).collect();
        old.vlans
            .iter()
            .map(Vlan::name)
            .filter(|n| !kept.contains(n))
            .collect()
    }

    /// Puts `new` in effect on the running system (not the stick).
    fn run_network(old: &Networks, new: &Networks) -> Result<(), String> {
        write_files(&running_network(), &network_files(new))?;
        // systemd-networkd leaves an interface whose file has gone.
        for name in gone(old, new) {
            let _ = host_run("ip", &["link", "delete", &name]);
        }
        host_run("networkctl", &["reload"])?;
        let mut again: Vec<&str> = Vec::new();
        for network in [old, new] {
            if let Network::Static { interface, .. } = &network.main {
                again.push(interface);
            }
            // The interface under a VLAN only if its VLANs changed.
            if old.vlans != new.vlans {
                again.extend(network.vlans.iter().map(|v| v.interface.as_str()));
            }
        }
        again.sort();
        again.dedup();
        let vlans: Vec<String> = new
            .vlans
            .iter()
            .filter(|v| !old.vlans.contains(v))
            .map(Vlan::name)
            .collect();
        for interface in again.into_iter().chain(vlans.iter().map(String::as_str)) {
            // Not found (unplugged, renamed) is no error here.
            let _ = host_run("networkctl", &["reconfigure", interface]);
        }
        Ok(())
    }

    /// Keeps `network` on the stick.
    fn keep_network(network: &Networks) -> Result<(), String> {
        write_files(&stick_network(), &network_files(network))
    }

    /// The network change waiting: this process's, or one made by
    /// another (`paritas system set` with no server running), seen as the
    /// running system's settings differing from the stick's.
    fn waiting(pending: &Option<PendingNetwork>) -> Result<PendingNetwork, String> {
        if let Some(p) = pending {
            return Ok(p.clone());
        }
        let (running, kept) = (files_in(&running_network()), files_in(&stick_network()));
        if !managed() || running == kept {
            return Err("no network change is waiting to be confirmed".into());
        }
        Ok(PendingNetwork {
            old: parse_network_files(&kept),
            new: parse_network_files(&running),
            until: 0,
        })
    }

    /// Confirms the network change waiting: kept on the stick.
    pub fn confirm_network() -> Result<String, String> {
        let mut pending = PENDING.lock().unwrap();
        keep_network(&waiting(&pending)?.new)?;
        *pending = None;
        Ok("the network settings are kept".into())
    }

    /// Undoes the network change waiting, now.
    pub fn revert_network() -> Result<String, String> {
        let mut pending = PENDING.lock().unwrap();
        let p = waiting(&pending)?;
        *pending = None;
        run_network(&p.new, &p.old)?;
        Ok("the network settings went back".into())
    }

    /// Undoes the network change waiting if its time is up: says so.
    pub fn network_due() -> Option<String> {
        let mut pending = PENDING.lock().unwrap();
        if now() < pending.as_ref()?.until {
            return None;
        }
        let p = pending.take()?;
        Some(match run_network(&p.new, &p.old) {
            Ok(()) => format!(
                "The network change ({}) was not confirmed within {} seconds: it was undone.",
                network_words(&p.new),
                CONFIRM_SECS
            ),
            Err(e) => format!(
                "The network change ({}) was not confirmed, and could not be undone: {e}. \
                 Restarting the server undoes it.",
                network_words(&p.new)
            ),
        })
    }

    /// At the server's start: a network change not confirmed before (the
    /// running system's settings differ from the stick's) is undone.
    pub fn settle_network() -> Option<String> {
        if !managed() {
            return None;
        }
        let running = files_in(&running_network());
        let kept = files_in(&stick_network());
        if running == kept {
            return None;
        }
        let (old, new) = (parse_network_files(&kept), parse_network_files(&running));
        Some(match run_network(&new, &old) {
            Ok(()) => format!(
                "A network change ({}) was not confirmed before the server restarted: it was undone.",
                network_words(&new)
            ),
            Err(e) => format!("A network change was not confirmed, and could not be undone: {e}."),
        })
    }

    fn network_words(network: &Networks) -> String {
        let main = match &network.main {
            Network::Dhcp => "DHCP".to_string(),
            Network::Static {
                interface, address, ..
            } => format!("{address} on {interface}"),
        };
        let vlans: Vec<String> = network
            .vlans
            .iter()
            .map(|v| format!("VLAN {} on {}", v.id, v.interface))
            .collect();
        [vec![main], vlans].concat().join(", ")
    }

    /// Applies new settings, and keeps them on the stick. Returns what
    /// changed, for the user.
    pub fn apply(mut new: SystemSettings) -> Result<String, String> {
        if !managed() {
            return Err(NOT_MANAGED.into());
        }
        check(&mut new)?;
        if !host(ZONEINFO).join(&new.timezone).is_file() {
            return Err(format!("{:?} is not a time zone", new.timezone));
        }
        let old = info().settings;
        let mut changed = Vec::new();

        if new.hostname != old.hostname {
            write(&stick("hostname"), &format!("{}\n", new.hostname), 0o644)?;
            write(
                &host("/etc/hostname"),
                &format!("{}\n", new.hostname),
                0o644,
            )?;
            let hosts = hosts_with(&read(&host("/etc/hosts")), &new.hostname);
            write(&host("/etc/hosts"), &hosts, 0o644)?;
            host_run("hostname", &[&new.hostname])?;
            // Announce the new name, and let Samba take it.
            let _ = host_run("systemctl", &["try-restart", "avahi-daemon.service"]);
            let _ = host_run(
                "systemctl",
                &["try-reload-or-restart", "smbd.service", "nmbd.service"],
            );
            changed.push(format!("host name {}", new.hostname));
        }

        if new.timezone != old.timezone {
            write(&stick("timezone"), &format!("{}\n", new.timezone), 0o644)?;
            let link = host("/etc/localtime");
            let tmp = link.with_extension("paritas-new");
            let _ = std::fs::remove_file(&tmp);
            std::os::unix::fs::symlink(Path::new(ZONEINFO).join(&new.timezone), &tmp)
                .and_then(|()| std::fs::rename(&tmp, &link))
                .map_err(|e| format!("/etc/localtime: {e}"))?;
            write(
                &host("/etc/timezone"),
                &format!("{}\n", new.timezone),
                0o644,
            )?;
            changed.push(format!("time zone {}", new.timezone));
        }

        if new.time_servers != old.time_servers {
            let text: String = new.time_servers.iter().map(|s| format!("{s}\n")).collect();
            write(&stick("timeservers"), &text, 0o644)?;
            let conf = host(TIMESYNC);
            if let Some(dir) = conf.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            write(&conf, &timesync_conf(&new.time_servers), 0o644)?;
            let _ = host_run("systemctl", &["try-restart", "systemd-timesyncd.service"]);
            changed.push(match new.time_servers.len() {
                0 => "the usual time servers".to_string(),
                _ => format!("time servers {}", new.time_servers.join(", ")),
            });
        }

        if new.kernel_options != old.kernel_options {
            crate::update::set_kernel_options(&stick(".."), &new.kernel_options)?;
            changed.push(match new.kernel_options.as_str() {
                "" => "no kernel options, from the next start on".to_string(),
                o => format!("kernel options {o}, from the next start on"),
            });
        }

        if new.ssh_keys != old.ssh_keys {
            let text: String = new.ssh_keys.iter().map(|k| format!("{k}\n")).collect();
            write(&stick("ssh/authorized_keys"), &text, 0o600)?;
            let dir = host("/root/.ssh");
            std::fs::create_dir_all(&dir).map_err(|e| format!("/root/.ssh: {e}"))?;
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            write(&dir.join("authorized_keys"), &text, 0o600)?;
            changed.push(format!("{} SSH key(s)", new.ssh_keys.len()));
        }

        // The network last: the answer may not reach a client whose
        // address it changes. In effect at once, but kept on the stick
        // only once confirmed (see the module).
        let mut confirm = false;
        if new.network != old.network {
            for name in gone(&old.network, &new.network) {
                let users = links_over(&name);
                if !users.is_empty() {
                    return Err(format!(
                        "{name} is in use by a running virtual machine: shut it down first"
                    ));
                }
            }
            let mut pending = PENDING.lock().unwrap();
            // A change while one waits goes back to where the first would.
            let back_to = pending
                .as_ref()
                .map_or_else(|| old.network.clone(), |p| p.old.clone());
            run_network(&old.network, &new.network)?;
            if new.network == back_to {
                *pending = None;
            } else {
                *pending = Some(PendingNetwork {
                    old: back_to,
                    new: new.network.clone(),
                    until: now() + CONFIRM_SECS,
                });
                confirm = true;
            }
            changed.push(format!("network: {}", network_words(&new.network)));
        }

        Ok(if changed.is_empty() {
            "nothing changed".into()
        } else if confirm {
            format!(
                "set {}: confirm the network change within {CONFIRM_SECS} seconds, \
                 from wherever the server can be reached, or it is undone",
                changed.join(", ")
            )
        } else {
            format!("set {}", changed.join(", "))
        })
    }

    /// Sets root's password (for the console; SSH takes keys only), and
    /// keeps its hash on the stick.
    pub fn set_root_password(password: &str) -> Result<(), String> {
        if !managed() {
            return Err(NOT_MANAGED.into());
        }
        if password.chars().count() < 8 || password.contains(['\n', '\r', '\0', ':']) {
            return Err(
                "the password must be at least 8 characters, on one line, without :".into(),
            );
        }
        let mut child = Command::new("chpasswd")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run chpasswd: {e}"))?;
        child
            .stdin
            .take()
            .expect("piped")
            .write_all(format!("root:{password}\n").as_bytes())
            .map_err(|e| format!("chpasswd: {e}"))?;
        let out = child
            .wait_with_output()
            .map_err(|e| format!("chpasswd: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "chpasswd: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let hash = read(&host("/etc/shadow"))
            .lines()
            .find_map(|l| l.strip_prefix("root:"))
            .and_then(|rest| rest.split(':').next())
            .map(String::from)
            .ok_or("root is not in /etc/shadow")?;
        write(&stick("users/root"), &format!("{hash}\n"), 0o600)
    }

    #[cfg(test)]
    mod clock_tests {
        use super::*;

        #[test]
        fn the_hardware_clocks_time() {
            assert_eq!(size_of::<RtcTime>(), 36);
            assert_eq!(RTC_SET_TIME as u32, 0x4024_700a);
            let at = |t| rtc_time(t).fields[..6].to_vec();
            assert_eq!(at(0), [0, 0, 0, 1, 0, 70]);
            // 2026-12-24 22:21:11, 2028-02-29 23:59:59, 2100-03-01 00:00:00.
            assert_eq!(at(1_798_150_871), [11, 21, 22, 24, 11, 126]);
            assert_eq!(at(1_835_481_599), [59, 59, 23, 29, 1, 128]);
            assert_eq!(at(4_107_542_400), [0, 0, 0, 1, 2, 200]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn main(main: Network) -> Networks {
        Networks {
            main,
            vlans: Vec::new(),
        }
    }

    #[test]
    fn time_servers() {
        let mut s = settings();
        check(&mut s).unwrap();
        assert_eq!(s.time_servers, ["pool.ntp.org", "192.0.2.1"]);
        assert_eq!(
            timesync_conf(&s.time_servers),
            "[Time]\nNTP=pool.ntp.org 192.0.2.1\nFallbackNTP=\n"
        );
        assert_eq!(timesync_conf(&[]), "[Time]\n");
        for good in ["router", "ntp1.example.com", "2001:db8::1"] {
            assert!(check_time_server(good).is_ok(), "{good}");
        }
        for bad in [
            "a b",
            "x\nNTP=y",
            "-a.example",
            "a..b",
            "a/b",
            "192.0.2.1:123",
        ] {
            assert!(check_time_server(bad).is_err(), "{bad:?}");
        }
        s.time_servers = vec!["a".into(); 5];
        assert!(check(&mut s).is_err());
    }

    #[test]
    fn kernel_options() {
        let tidy = check_kernel_options("  nomodeset\n usb-storage.quirks=152d:0578:u  ");
        assert_eq!(tidy.unwrap(), "nomodeset usb-storage.quirks=152d:0578:u");
        assert_eq!(check_kernel_options(" \n"), Ok(String::new()));
        for good in [
            "intel_iommu=on",
            "pci=noaer,nomsi",
            "video=HDMI-A-1:1024x768@60",
        ] {
            assert!(check_kernel_options(good).is_ok(), "{good}");
        }
        for bad in [
            "a;b",
            "$x",
            "a\"b",
            "a\\b",
            "a{b",
            "x*",
            "a'b",
            "a|b",
            "a&b",
            "a#b",
            "\u{e9}",
            "=x",
            "--",
            "init=/bin/sh",
            "boot=local",
            "live-media=/dev/sda",
            "paritas.stick=1",
            "toram",
            "root=/dev/sda",
            "panic=0",
            "systemd.machine_id=1",
        ] {
            assert!(check_kernel_options(bad).is_err(), "{bad:?}");
        }
        assert!(check_kernel_options(&"a".repeat(513)).is_err());
    }

    fn settings() -> SystemSettings {
        SystemSettings {
            hostname: " tower ".into(),
            timezone: "Europe/London".into(),
            time_servers: vec![" pool.ntp.org ".into(), "".into(), "192.0.2.1".into()],
            kernel_options: String::new(),
            network: main(Network::Static {
                interface: "enp2s0".into(),
                address: "192.168.1.10/24".into(),
                gateway: Some("".into()),
                dns: vec!["192.168.1.1".into(), " ".into()],
            }),
            ssh_keys: vec![
                " ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGg4cXk2bmV3a2V5Zm9ydGVzdGluZ3BhcmkK me@pc "
                    .into(),
                "".into(),
            ],
        }
    }

    const OPENSSH_SUFFIX_TEST: &str = "@openssh.com";

    #[test]
    fn checks() {
        let mut s = settings();
        check(&mut s).unwrap();
        assert_eq!(s.hostname, "tower");
        assert_eq!(s.ssh_keys.len(), 1);
        assert!(s.ssh_keys[0].starts_with("ssh-ed25519 "));
        let Network::Static { gateway, dns, .. } = &s.network.main else {
            panic!()
        };
        assert_eq!(gateway, &None);
        assert_eq!(dns, &["192.168.1.1"]);

        for bad in ["", "-a", "a-", "a b", "a.b", &"x".repeat(64)] {
            assert!(check_hostname(bad).is_err(), "{bad}");
        }
        assert!(check_hostname("nas-01").is_ok());
        for bad in ["", "../etc/passwd", "Europe/../x", "/UTC", "a b"] {
            assert!(check_timezone_name(bad).is_err(), "{bad}");
        }
        assert!(check_timezone_name("America/Argentina/Buenos_Aires").is_ok());
        assert!(check_timezone_name("Etc/GMT+5").is_ok());
        for bad in [
            "192.168.1.10",
            "192.168.1.10/33",
            "0.0.0.0/8",
            "nas/24",
            "fe80::1/129",
        ] {
            assert!(check_cidr(bad).is_err(), "{bad}");
        }
        assert!(check_cidr("fd00::10/64").is_ok());
        let mut s = settings();
        s.network = main(Network::Static {
            interface: "enp2s0\n[Network]".into(),
            address: "10.0.0.2/8".into(),
            gateway: None,
            dns: vec![],
        });
        assert!(check(&mut s).is_err(), "no injection into the network file");
        assert!(check_ssh_key("ssh-ed25519 AAAA").is_err());
        let blob = "AAAAGnNrLXNzaC1lZDI1NTE5QG9wZW5zc2guY29tAAAAI";
        assert!(check_ssh_key(&format!("sk-ssh-ed25519{OPENSSH_SUFFIX_TEST} {blob} key")).is_ok());
        assert!(check_ssh_key(&format!("sk-other{OPENSSH_SUFFIX_TEST} {blob}")).is_err());
        assert!(check_ssh_key(&format!("sk-ssh-ed25519 {blob}")).is_err());
        assert!(
            check_ssh_key("command=\"x\" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGg4cXk2").is_err()
        );
        assert!(check_ssh_key("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGg4cXk2\nssh-rsa x").is_err());
        assert_eq!(keys_in("# c\n\n ssh-rsa AAAA x \n"), ["ssh-rsa AAAA x"]);
    }

    #[test]
    fn main_network_file() {
        let mut s = settings();
        check(&mut s).unwrap();
        let text = network_file(&s.network.main).unwrap();
        assert!(text.contains("[Match]\nName=enp2s0\n"));
        assert!(text.contains("Address=192.168.1.10/24\n"));
        assert!(!text.contains("Gateway"));
        assert_eq!(parse_network_file(&text), s.network.main);
        let full = Network::Static {
            interface: "eth0".into(),
            address: "10.0.0.5/8".into(),
            gateway: Some("10.0.0.1".into()),
            dns: vec!["1.1.1.1".into(), "9.9.9.9".into()],
        };
        assert_eq!(parse_network_file(&network_file(&full).unwrap()), full);
        assert_eq!(network_file(&Network::Dhcp), None);
        assert_eq!(parse_network_file(""), Network::Dhcp);
    }

    #[test]
    fn vlans() {
        let vlan = |interface: &str, id: u16, address: VlanAddress| Vlan {
            interface: interface.into(),
            id,
            address,
        };
        let fixed = VlanAddress::Static {
            address: " 10.0.30.5/24 ".into(),
            gateway: Some("10.0.30.1".into()),
            dns: vec!["10.0.30.1".into(), "".into()],
        };
        let mut s = settings();
        s.network.vlans = vec![
            vlan("enp2s0", 20, VlanAddress::None),
            vlan("enp2s0", 30, fixed),
            vlan("enp3s0", 20, VlanAddress::Dhcp),
        ];
        check(&mut s).unwrap();
        let files = network_files(&s.network);
        let names: Vec<&str> = files.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "10-paritas.network",
                "11-paritas-enp3s0.network",
                "12-paritas-enp2s0.20.netdev",
                "12-paritas-enp2s0.20.network",
                "12-paritas-enp2s0.30.netdev",
                "12-paritas-enp2s0.30.network",
                "12-paritas-enp3s0.20.netdev",
                "12-paritas-enp3s0.20.network",
            ]
        );
        assert!(names.iter().all(|n| is_ours(n)) && !is_ours("80-wired.network"));
        assert!(!is_ours("10-paritas.network.tmp"), "the copy beside it");
        // Each interface's file names its VLANs, in its [Network] part.
        assert!(files["10-paritas.network"].ends_with("VLAN=enp2s0.20\nVLAN=enp2s0.30\n"));
        let dhcp = &files["11-paritas-enp3s0.network"];
        assert!(dhcp.contains("DHCP=yes\n") && dhcp.contains("VLAN=enp3s0.20\n\n[DHCPv4]"));
        assert!(files["12-paritas-enp2s0.20.netdev"].contains("Kind=vlan\n\n[VLAN]\nId=20\n"));
        assert!(!files["12-paritas-enp2s0.20.network"].contains("DHCP"));
        let fixed = &files["12-paritas-enp2s0.30.network"];
        assert!(fixed.contains("Address=10.0.30.5/24\nDNS=10.0.30.1\n"));
        assert!(fixed.contains("[Route]\nGateway=10.0.30.1\nMetric=2048\n"));
        // Read back as they were; and as they are sent.
        assert_eq!(parse_network_files(&files), s.network);
        let sent = serde_json::to_value(&s.network).unwrap();
        assert_eq!(sent["mode"], "static");
        assert_eq!(sent["vlans"][0]["mode"], "none");
        assert_eq!(serde_json::from_value::<Networks>(sent).unwrap(), s.network);
        // As an older version kept them.
        let old = serde_json::from_str::<Networks>(r#"{"mode":"dhcp"}"#).unwrap();
        assert_eq!(old, Networks::default());
        assert!(network_files(&old).is_empty());

        for bad in [
            vec![vlan("enp2s0", 0, VlanAddress::None)],
            vec![vlan("enp2s0", 4095, VlanAddress::None)],
            vec![vlan("enp2s0\n", 20, VlanAddress::None); 2],
            vec![vlan("a b", 20, VlanAddress::None)],
            vec![
                vlan("enp2s0", 20, VlanAddress::None),
                vlan("enp2s0.20", 30, VlanAddress::None),
            ],
            vec![vlan(
                "enp2s0",
                20,
                VlanAddress::Static {
                    address: "10.0.0.1".into(),
                    gateway: None,
                    dns: vec![],
                },
            )],
        ] {
            let mut s = settings();
            s.network.vlans = bad.clone();
            assert!(check(&mut s).is_err(), "{bad:?}");
        }

        assert_eq!(
            Vlan::parse("enp2s0.20"),
            Ok(vlan("enp2s0", 20, VlanAddress::None))
        );
        assert_eq!(
            Vlan::parse("enp2s0.20=dhcp"),
            Ok(vlan("enp2s0", 20, VlanAddress::Dhcp))
        );
        assert_eq!(
            Vlan::parse("enp2s0.20=10.0.0.5/24,gateway=10.0.0.1,dns=10.0.0.1,dns=9.9.9.9"),
            Ok(vlan(
                "enp2s0",
                20,
                VlanAddress::Static {
                    address: "10.0.0.5/24".into(),
                    gateway: Some("10.0.0.1".into()),
                    dns: vec!["10.0.0.1".into(), "9.9.9.9".into()],
                }
            ))
        );
        for bad in ["20", "enp2s0", "enp2s0.x", "enp2s0.20=10.0.0.5/24,10.0.0.1"] {
            assert!(Vlan::parse(bad).is_err(), "{bad}");
        }

        // The kernel's 15 characters.
        assert_eq!(vlan_name("enp2s0", 4094), "enp2s0.4094");
        let long = vlan_name("enx001122334455", 100);
        assert_eq!(long, "v1122334455.100");
        assert!(check_interface(&long).is_ok());
        assert_eq!(vlan_name("enx001122334455", 7).len(), 15);
    }

    #[test]
    fn interfaces() {
        let ip = r#"[
          {"ifname":"lo","link_type":"loopback","operstate":"UNKNOWN","address":"00:00:00:00:00:00","addr_info":[{"family":"inet","local":"127.0.0.1","prefixlen":8,"scope":"host"}]},
          {"ifname":"enp3s0","link_type":"ether","operstate":"DOWN","address":"52:54:00:00:00:02","addr_info":[]},
          {"ifname":"enp2s0","link_type":"ether","operstate":"UP","address":"52:54:00:00:00:01","addr_info":[
            {"family":"inet","local":"192.168.1.10","prefixlen":24,"scope":"global"},
            {"family":"inet6","local":"fe80::1","prefixlen":64,"scope":"link"}]},
          {"ifname":"docker0","link_type":"ether","operstate":"DOWN","address":"02:42:00:00:00:01","linkinfo":{"info_kind":"bridge"},"addr_info":[]},
          {"ifname":"enp2s0.20","link":"enp2s0","link_type":"ether","operstate":"UP","address":"52:54:00:00:00:01","linkinfo":{"info_kind":"vlan","info_data":{"protocol":"802.1Q","id":20,"flags":["REORDER_HDR"]}},"addr_info":[]}
        ]"#;
        let mut found = interfaces_in(ip);
        assert_eq!(found.len(), 3);
        let vlan = found.remove(1);
        assert_eq!(vlan.name, "enp2s0.20");
        assert_eq!(
            vlan.vlan,
            Some(VlanOf {
                id: 20,
                interface: "enp2s0".into()
            })
        );
        assert_eq!(found[0].vlan, None);
        assert_eq!(found[0].name, "enp2s0");
        assert!(found[0].up);
        assert_eq!(found[0].addresses, ["192.168.1.10/24"]);
        assert!(!found[1].up);
        assert_eq!(interfaces_in("not json"), []);
        let routes = r#"[{"dst":"default","gateway":"192.168.1.1","dev":"enp2s0","metric":100},
          {"dst":"default","gateway":"192.168.1.2","dev":"enp2s0","metric":200},
          {"dst":"default","dev":"ppp0"}]"#;
        assert_eq!(
            gateways_in(routes),
            [("enp2s0".to_string(), "192.168.1.1".to_string())]
        );
        assert!(gateways_in("").is_empty());
    }

    #[test]
    fn zones_and_hosts() {
        assert!(offered_zone("UTC"));
        assert!(offered_zone("Europe/London"));
        assert!(offered_zone("America/Argentina/Salta"));
        assert!(!offered_zone("US/Eastern"));
        assert!(!offered_zone("posix/Europe/London"));
        assert!(!offered_zone("zone.tab"));
        assert_eq!(
            hosts_with(
                "127.0.0.1\tlocalhost\n127.0.1.1\tparitas\n::1\tlocalhost\n",
                "tower"
            ),
            "127.0.0.1\tlocalhost\n127.0.1.1\ttower\n::1\tlocalhost\n"
        );
        assert_eq!(
            hosts_with("127.0.0.1 localhost\n", "t"),
            "127.0.0.1 localhost\n127.0.1.1\tt\n"
        );
    }
}
