//! The demo's virtual machines and packages, which follow what is done to
//! them with no system behind them; and a machine's screen, a VNC server
//! drawing a still picture.

use crate::consoles::Terminal;
use paritasd::docker::Location;
use paritasd::packages::{Package, PackageInfo, PackagesInfo};
use paritasd::vm_tools::{self, Guest, GuestTools};
use paritasd::vms::{
    ACTIONS, EJECT_TOOLS, GuestOs, INSERT_TOOLS, PrivateNetwork, VmAddress, VmConfig, VmInfo,
    VmNetwork, VmNic, VmSpec, VmsInfo,
};
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

struct Machine {
    config: VmConfig,
    state: &'static str,
    /// The guest tools' disc is in its CD drive.
    disc: bool,
}

struct State {
    enabled: bool,
    array: bool,
    location: Location,
    /// The pool their disks are on, if on one.
    pool: Option<String>,
    machines: BTreeMap<String, Machine>,
    /// The packages installed.
    installed: Vec<String>,
    /// The guest tools' disc was fetched.
    tools: bool,
}

/// The demo's machines and packages.
pub struct DemoVms(Mutex<State>);

impl std::fmt::Debug for DemoVms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoVms")
    }
}

fn machine(n: u8, state: &'static str, mut spec: VmSpec) -> (String, Machine) {
    give_macs(n, &mut spec);
    (
        spec.name.clone(),
        Machine {
            state,
            disc: false,
            config: VmConfig {
                spec,
                uuid: format!("00000000-0000-4000-a000-0000000000{n:02x}"),
                machine: "pc-q35-10.0".into(),
                template: None,
            },
        },
    )
}

impl Default for DemoVms {
    fn default() -> DemoVms {
        DemoVms(Mutex::new(State {
            enabled: true,
            array: true,
            location: Location::Auto,
            pool: None,
            installed: Vec::new(),
            tools: false,
            machines: BTreeMap::from([
                machine(
                    1,
                    "running",
                    VmSpec {
                        name: "homeassistant".into(),
                        cpus: 2,
                        memory_mib: 4096,
                        disk_gib: 64,
                        uefi: true,
                        nics: vec![VmNic::default()],
                        autostart: true,
                        usb: choices()
                            .into_iter()
                            .filter(|c| c.pick.id == "10c4:ea60")
                            .map(|c| c.pick)
                            .collect(),
                        ..VmSpec::default()
                    },
                ),
                machine(
                    2,
                    "running",
                    VmSpec {
                        name: "debian-test".into(),
                        cpus: 2,
                        memory_mib: 2048,
                        disk_gib: 32,
                        uefi: true,
                        iso: Some("/mnt/user/isos/debian-13-netinst.iso".into()),
                        nics: vec![VmNic::on(VmNetwork::Private)],
                        ..VmSpec::default()
                    },
                ),
                machine(
                    3,
                    "stopped",
                    VmSpec {
                        name: "windows".into(),
                        os: GuestOs::Windows,
                        secure: true,
                        cpus: 4,
                        memory_mib: 8192,
                        disk_gib: 120,
                        uefi: true,
                        nics: vec![VmNic::default()],
                        ..VmSpec::default()
                    },
                ),
            ]),
        }))
    }
}

/// The demo's PCI devices, and which machines can be given.
fn pci_choices() -> Vec<paritasd::vm_pci::Choice> {
    use paritasd::vm_pci::{Choice, PciPick};
    let choice = |slot: &str, id: &str, name: &str, class: &str| Choice {
        pick: PciPick {
            slot: format!("0000:{slot}"),
            id: id.into(),
            name: name.into(),
        },
        class: class.into(),
        ..Choice::default()
    };
    vec![
        Choice {
            with: vec!["NVIDIA Corporation GP107GL High Definition Audio Controller".into()],
            ..choice(
                "01:00.0",
                "10de:1cb1",
                "NVIDIA Corporation GP107GL [Quadro P1000]",
                "VGA compatible controller",
            )
        },
        Choice {
            note: Some("the server uses it as enp3s0".into()),
            ..choice(
                "03:00.0",
                "8086:15f3",
                "Intel Corporation Ethernet Controller I225-V",
                "Ethernet controller",
            )
        },
        Choice {
            refused: Some("it draws the server's own screen".into()),
            ..choice(
                "00:02.0",
                "8086:46d1",
                "Intel Corporation Alder Lake-N [UHD Graphics]",
                "VGA compatible controller",
            )
        },
        Choice {
            refused: Some("disks are behind it: sda, sdb, sdc".into()),
            ..choice(
                "00:17.0",
                "8086:54d3",
                "Intel Corporation Alder Lake-N SATA AHCI Controller",
                "SATA controller",
            )
        },
    ]
}

fn give_macs(n: u8, spec: &mut VmSpec) {
    for (k, nic) in spec.nics.iter_mut().enumerate() {
        if nic.mac.is_empty() {
            nic.mac = format!("52:54:00:00:{:02x}:{n:02x}", k + 1);
        }
    }
}

/// The demo's USB devices machines can be given.
fn choices() -> Vec<paritasd::vm_usb::UsbChoice> {
    paritasd::vm_usb::choices(&crate::demo_hardware::hardware().usb)
}

impl DemoVms {
    /// The array was started or stopped: the machines with it.
    pub fn set_array(&self, started: bool) {
        let mut s = self.0.lock().unwrap();
        s.array = started;
        let up = started && s.enabled;
        for m in s.machines.values_mut() {
            m.state = if up && m.config.spec.autostart {
                "running"
            } else {
                "stopped"
            };
        }
    }

    pub fn info(&self) -> VmsInfo {
        let s = self.0.lock().unwrap();
        let ready = s.enabled && s.array;
        let slot = match s.location {
            Location::Disk(slot) => slot,
            _ => 1,
        };
        let used: u64 = s
            .machines
            .values()
            .filter(|m| m.state != "stopped")
            .map(|m| m.config.spec.memory_mib)
            .sum();
        VmsInfo {
            templates: paritasd::vm_templates::all(),
            unavailable: None,
            enabled: s.enabled,
            ready,
            location: match &s.pool {
                Some(pool) => format!("{}{pool}", paritasd::pools::WORD),
                None => s.location.value(),
            },
            disk: Some(match &s.pool {
                Some(pool) => format!("the pool {pool}"),
                None => format!("disk {}", slot + 1),
            }),
            folder: ready.then(|| match &s.pool {
                Some(pool) => format!("/mnt/pools/{pool}/vms"),
                None => format!("/mnt/disk{}/vms", slot + 1),
            }),
            accelerated: true,
            cpus: 8,
            memory_mib: 32 << 10,
            memory_free_mib: (26u64 << 10).saturating_sub(used),
            private: ready.then(|| PrivateNetwork {
                bridge: "pvm0".into(),
                subnet: "192.168.122.0/24".into(),
                gateway: "192.168.122.1".into(),
            }),
            error: None,
            machines: s
                .machines
                .values()
                .enumerate()
                .map(|(at, m)| {
                    let c = &m.config;
                    let up = m.state != "stopped";
                    let nics = c.spec.nics.iter().enumerate();
                    let addresses = nics.clone().filter(|_| up).map(|(n, nic)| VmAddress {
                        nic: n,
                        network: nic.network.name().into(),
                        address: match (nic.network, nic.vlan) {
                            (VmNetwork::Private, _) => format!("192.168.122.{}", 41 + at),
                            (_, Some(id)) => format!("10.0.{}.{}", id % 256, 41 + at),
                            _ => format!("192.168.1.{}", 41 + at + 20 * n),
                        },
                    });
                    let through = nics.filter(|_| up).map(|(_, nic)| match nic.network {
                        VmNetwork::Private => String::new(),
                        VmNetwork::Lan => {
                            let base = nic.interface.clone().unwrap_or("enp2s0".into());
                            nic.vlan
                                .map_or(base.clone(), |id| paritasd::system::vlan_name(&base, id))
                        }
                    });
                    let disk = ready && c.spec.disk_gib > 0;
                    VmInfo {
                        state: m.state.into(),
                        addresses: addresses.collect(),
                        through: through.collect(),
                        disk_path: disk.then(|| {
                            format!("/mnt/disk{}/vms/{}/disk.qcow2", slot + 1, c.spec.name)
                        }),
                        disk_used: disk.then_some((c.spec.disk_gib << 30) / 6),
                        usb_there: vec![true; if up { c.spec.usb.len() } else { 0 }],
                        guest: (up && c.spec.name == "homeassistant").then(|| Guest {
                            agent: "10.0.2".into(),
                            system: Some("Home Assistant OS 16.3".into()),
                        }),
                        tools_disc: up && m.disc,
                        busy: None,
                        error: None,
                        config: c.clone(),
                    }
                })
                .collect(),
            usb: choices(),
            pci_devices: pci_choices(),
            pci_unavailable: None,
            tools: GuestTools {
                version: vm_tools::VERSION.into(),
                bytes: vm_tools::BYTES,
                have: s.tools,
                fetching: None,
                commands: vm_tools::commands(),
            },
        }
    }

    fn need_ready(s: &State) -> Result<(), String> {
        match (s.enabled, s.array) {
            (false, _) => Err("virtual machines are off: turn them on first".into()),
            (_, false) => Err("virtual machines run while the array is started".into()),
            _ => Ok(()),
        }
    }

    pub fn set(&self, enabled: Option<bool>, location: Option<String>) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        if let Some(words) = location {
            let pool = words.strip_prefix(paritasd::pools::WORD);
            let pool = pool.map(str::to_owned);
            let new = match pool {
                Some(_) => s.location,
                None => Location::parse(&words)?,
            };
            if (new, &pool) != (s.location, &s.pool) && !s.machines.is_empty() {
                return Err("there are virtual machines with disks where they are now".into());
            }
            (s.location, s.pool) = (new, pool);
        }
        s.enabled = enabled.unwrap_or(s.enabled);
        if !s.enabled {
            s.machines.values_mut().for_each(|m| m.state = "stopped");
        }
        Ok(if s.enabled {
            "virtual machines are on".into()
        } else {
            "virtual machines are off".into()
        })
    }

    pub fn save(&self, mut spec: VmSpec, new: bool) -> Result<String, String> {
        spec.check()?;
        let mut s = self.0.lock().unwrap();
        Self::need_ready(&s)?;
        let name = spec.name.clone();
        match (s.machines.get_mut(&name), new) {
            (Some(_), true) => Err(format!("there is a virtual machine {name} already")),
            (None, false) => Err(format!("there is no virtual machine {name}")),
            (Some(m), false) => {
                if m.state != "stopped" {
                    return Err(format!("{name} is running: shut it down to change it"));
                }
                if spec.disk_gib < m.config.spec.disk_gib {
                    return Err("a disk can be made larger, not smaller".into());
                }
                give_macs(m.config.uuid.bytes().last().unwrap_or(1), &mut spec);
                m.config.spec = spec;
                Ok(format!("{name} is saved"))
            }
            (None, true) => {
                let n = s.machines.len() as u8 + 10;
                let template = spec
                    .image
                    .take()
                    .and_then(|i| i.strip_prefix("template:").map(String::from));
                // One from a template is there at once in the demo, and runs.
                let state = if template.is_some() && spec.autostart {
                    "running"
                } else {
                    "stopped"
                };
                let (at, mut made) = machine(n, state, spec);
                made.config.template = template;
                s.machines.insert(at, made);
                Ok(format!("{name} is made"))
            }
        }
    }

    pub fn remove(&self, name: &str, disk: bool) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        match s.machines.get(name) {
            None => return Err(format!("there is no virtual machine {name}")),
            Some(m) if m.state != "stopped" => {
                return Err(format!("{name} is running: shut it down first"));
            }
            _ => {}
        }
        s.machines.remove(name);
        Ok(format!(
            "{name} is removed{}",
            if disk {
                String::new()
            } else {
                format!("; its disk is kept, in vms/{name}")
            }
        ))
    }

    pub fn act(&self, name: &str, action: &str) -> Result<String, String> {
        if !ACTIONS.contains(&action) {
            return Err(format!("{action}: not one of {}", ACTIONS.join(", ")));
        }
        let mut s = self.0.lock().unwrap();
        Self::need_ready(&s)?;
        let m = s
            .machines
            .get_mut(name)
            .ok_or_else(|| format!("there is no virtual machine {name}"))?;
        let (state, said) = match (action, m.state) {
            ("start", "stopped") => ("running", "is started"),
            ("start", _) => return Err(format!("{name} is running")),
            (_, "stopped") => return Err(format!("{name} is not running")),
            ("pause", _) => ("paused", "is paused"),
            ("resume", _) => ("running", "goes on"),
            ("reset", _) => ("running", "is starting again"),
            ("shutdown", _) => ("stopped", "is shutting down"),
            (INSERT_TOOLS, now) => {
                if m.config.spec.os != GuestOs::Windows {
                    return Err("the disc is for Windows".into());
                }
                m.disc = true;
                (now, "has the guest tools' disc in its CD drive")
            }
            (EJECT_TOOLS, now) => {
                m.disc = false;
                (now, "has the guest tools' disc no more")
            }
            _ => ("stopped", "is off"),
        };
        m.state = state;
        m.disc &= state != "stopped";
        s.tools |= action == INSERT_TOOLS;
        Ok(format!("{name} {said}"))
    }

    pub fn images(&self) -> Vec<String> {
        vec![
            "/mnt/user/isos/debian-13-netinst.iso".into(),
            "/mnt/user/isos/windows-11.iso".into(),
        ]
    }

    pub fn screen(&self, name: &str) -> Result<Box<dyn Terminal>, String> {
        let s = self.0.lock().unwrap();
        match s.machines.get(name) {
            Some(m) if m.state != "stopped" => Ok(Box::new(DemoScreen::new(name))),
            _ => Err(format!("{name} is not running")),
        }
    }

    pub fn packages(&self) -> PackagesInfo {
        let s = self.0.lock().unwrap();
        let installed = s.installed.iter().any(|n| n == "iperf3");
        PackagesInfo {
            packages: vec![PackageInfo {
                package: Package {
                    name: "iperf3".into(),
                    title: "iPerf3".into(),
                    category: "Network".into(),
                    summary: "Measures how fast the network is between two computers: run it as \
                              a server on one, and as a client on the other."
                        .into(),
                    usage: "iperf3 -s".into(),
                    homepage: "https://iperf.fr/".into(),
                    page: String::new(),
                    version: "3.18-2".into(),
                    bytes: 110 << 10,
                    sha256: String::new(),
                },
                installed,
                active: installed,
            }],
            ..PackagesInfo::default()
        }
    }

    pub fn install(&self, name: &str) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        if name != "iperf3" {
            return Err(format!("there is no package {name} to install"));
        }
        if s.installed.iter().any(|n| n == name) {
            return Err("iPerf3 is installed already".into());
        }
        s.installed.push(name.into());
        Ok("iPerf3 3.18-2 is installed".into())
    }

    pub fn uninstall(&self, name: &str) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        let before = s.installed.len();
        s.installed.retain(|n| n != name);
        if s.installed.len() == before {
            return Err(format!("{name} is not installed"));
        }
        Ok(format!("{name} is removed"))
    }
}

const WIDTH: usize = 640;
const HEIGHT: usize = 400;

#[derive(Default)]
struct Screen {
    out: VecDeque<u8>,
    took: Vec<u8>,
    /// How far the greeting got.
    step: u8,
    drawn: bool,
    /// Whether the last picture is out of date.
    stale: bool,
    /// Moves a square, so that typing is seen to do something.
    typed: usize,
}

/// A machine's screen: enough of a VNC server (RFB 3.8) for the page.
struct DemoScreen(Mutex<Screen>, Condvar, String);

impl DemoScreen {
    fn new(name: &str) -> DemoScreen {
        let mut s = Screen::default();
        s.out.extend(b"RFB 003.008\n");
        DemoScreen(Mutex::new(s), Condvar::new(), name.into())
    }
}

impl Screen {
    fn be16(&mut self, v: usize) {
        self.out.extend((v as u16).to_be_bytes());
    }

    /// The picture: a gradient, a bar, and a square for what was typed.
    /// Raw pixels, as the page asks for them: red, green, blue, nothing.
    fn draw(&mut self) {
        self.out.extend([0, 0]);
        self.be16(1);
        for v in [0, 0, WIDTH, HEIGHT] {
            self.be16(v);
        }
        self.out.extend([0; 4]);
        let square = 40 + (self.typed * 24) % (WIDTH - 80);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let px = if y < 28 {
                    [36, 41, 56]
                } else if (y > 180 && y < 210) && (x >= square && x < square + 30) {
                    [250, 204, 21]
                } else {
                    [
                        (30 + x * 50 / WIDTH) as u8,
                        (60 + y * 90 / HEIGHT) as u8,
                        (110 + (x + y) * 90 / (WIDTH + HEIGHT)) as u8,
                    ]
                };
                self.out.extend(px);
                self.out.push_back(0);
            }
        }
        self.drawn = true;
        self.stale = false;
    }

    /// Takes one message from what the page sent, if all of it has come.
    fn take(&mut self, name: &str) -> bool {
        let n = self.took.len();
        let used = match self.step {
            0 if n >= 12 => {
                self.out.extend([1, 1]);
                12
            }
            1 if n >= 1 => {
                self.out.extend([0; 4]);
                1
            }
            2 if n >= 1 => {
                self.be16(WIDTH);
                self.be16(HEIGHT);
                // The pixels it has: 32 bits, 8 of each colour.
                self.out
                    .extend([32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0]);
                self.out.extend((name.len() as u32).to_be_bytes());
                self.out.extend(name.bytes());
                1
            }
            0..=2 => return false,
            _ => {
                let need = match self.took.first() {
                    None => return false,
                    Some(0) => 20,
                    Some(2) if n >= 4 => {
                        4 + 4 * usize::from(u16::from_be_bytes([self.took[2], self.took[3]]))
                    }
                    Some(2) => return false,
                    Some(3) => 10,
                    Some(4) => 8,
                    Some(5) => 6,
                    Some(_) => 12,
                };
                if n < need {
                    return false;
                }
                match self.took[0] {
                    3 if !self.drawn || self.took[1] == 0 => self.draw(),
                    4 | 255 => {
                        self.typed += 1;
                        // One picture for all that was typed until the last
                        // one has gone out: each is a megabyte.
                        self.stale = true;
                    }
                    _ => {}
                }
                need
            }
        };
        self.step = (self.step + 1).min(3);
        self.took.drain(..used);
        true
    }
}

impl Terminal for DemoScreen {
    fn read(&self, buf: &mut [u8], wait: Duration) -> io::Result<Option<usize>> {
        let s = self.0.lock().unwrap();
        let (mut s, _) = self
            .1
            .wait_timeout_while(s, wait, |s| s.out.is_empty() && !s.stale)
            .unwrap();
        if s.out.is_empty() && s.stale {
            s.draw();
        }
        if s.out.is_empty() {
            return Ok(None);
        }
        let n = s.out.len().min(buf.len());
        for (to, from) in buf.iter_mut().zip(s.out.drain(..n)) {
            *to = from;
        }
        Ok(Some(n))
    }

    fn write_all(&self, data: &[u8], _: Duration) -> io::Result<()> {
        let mut s = self.0.lock().unwrap();
        s.took.extend(data);
        while s.take(&self.2) {}
        self.1.notify_all();
        Ok(())
    }

    fn resize(&self, _: u16, _: u16) -> io::Result<()> {
        Ok(())
    }
}
