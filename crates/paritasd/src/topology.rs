//! What each disk is attached to: the controller in the computer, and the SAS
//! expanders, USB hubs or port multipliers on the way from it, one behind
//! the other. The kernel's `/sys` has that in the path of each disk's device:
//!
//! ```text
//! pci0000:00/0000:00:01.0/0000:01:00.0/host0/port-0:0/expander-0:0/
//!   port-0:0:4/expander-0:1/port-0:1:2/end_device-0:1:2/target0:0:9/0:0:9:0/block/sdk
//! pci0000:00/0000:00:14.0/usb2/2-1/2-1.3/2-1.3:1.0/host5/target5:0:0/5:0:0:0/block/sde
//! pci0000:00/0000:00:17.0/ata3/host2/target2:0:0/2:0:0:0/block/sdc
//! ```
//!
//! Hubs are listed only if a disk is behind them; a controller for disks and a
//! SAS expander also without one: a shelf may have been plugged in just now.

use crate::hardware::{PciDevice, usb_speed};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What a part between the computer and its disks is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A controller of the computer's: SATA, SAS, USB, NVMe, ….
    Controller,
    /// A SAS expander, as in a backplane or a shelf of disks.
    Expander,
    /// A SATA port multiplier.
    Multiplier,
    /// A USB hub.
    Hub,
    /// A USB enclosure with several disks behind one plug.
    Enclosure,
}

/// A part that disks are attached through.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// What it goes by here: stays the same while nothing is replugged.
    pub id: String,
    /// What it is attached to; nothing for a controller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// What it is.
    pub kind: Kind,
    /// Its model, or what it is in words.
    pub name: String,
    /// More of it, in words: `SATA controller, Intel Corporation`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// How it is linked to its parent: `4 × 12 Gbit/s`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Where it is: a PCI address, or a USB port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// A disk, and what it is attached to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drive {
    /// The disk.
    pub disk: PathBuf,
    /// The [`Part::id`] of what it is attached to.
    pub parent: String,
    /// Its link: `6 Gbit/s`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The bay it is in, if its backplane numbers them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bay: Option<u32>,
    /// Its size.
    pub bytes: u64,
    /// Its model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Its serial number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// Whether the system starts from it.
    #[serde(default)]
    pub boot: bool,
}

/// All of it. Each part comes after the one it is attached to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topology {
    /// The parts.
    pub parts: Vec<Part>,
    /// The disks.
    pub drives: Vec<Drive>,
}

/// Reads that of the system this runs on.
pub fn read() -> Topology {
    let pci = crate::hardware::pci_devices().unwrap_or_default();
    let mut out = read_at(Path::new("/sys"), &pci);
    for d in &mut out.drives {
        (d.model, d.serial, ..) = crate::scan::describe(&d.disk);
        d.boot = crate::scan::is_boot_disk(&d.disk);
    }
    out
}

/// Reads it from the `/sys` at `sys`, with the names of the PCI devices.
pub fn read_at(sys: &Path, pci: &[PciDevice]) -> Topology {
    let mut found = Found {
        pci,
        parts: Vec::new(),
        drives: Vec::new(),
    };
    let mut names: Vec<String> = std::fs::read_dir(sys.join("block"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_disk(n))
        .collect();
    // sdb before sdaa.
    names.sort_by_key(|n| (n.len(), n.clone()));
    for name in names {
        if let Ok(at) = std::fs::canonicalize(sys.join("block").join(&name)) {
            found.disk(&name, &at);
        }
    }
    let expanders = std::fs::read_dir(sys.join("class/sas_expander"));
    let expanders = expanders.into_iter().flatten().flatten();
    let mut expanders: Vec<PathBuf> = expanders
        .filter_map(|e| {
            // …/expander-0:0/sas_expander/expander-0:0
            let at = std::fs::canonicalize(e.path()).ok()?;
            Some(at.parent()?.parent()?.to_owned())
        })
        .collect();
    expanders.sort();
    for at in expanders {
        found.way(&at, "");
    }
    // SCSI, RAID, SATA and SAS.
    let holds_disks = |d: &&PciDevice| ["0100", "0104", "0106", "0107"].contains(&&*d.class_id);
    for d in pci.iter().filter(holds_disks) {
        let slot = match d.slot.matches(':').count() {
            1 => format!("0000:{}", d.slot),
            _ => d.slot.clone(),
        };
        let at = sys.join("bus/pci/devices").join(&slot);
        found.controller(Some((&slot, &at)), "");
    }
    found.finish()
}

/// Whether a block device is one that is plugged in, and not made by the
/// kernel, or an optical drive.
fn is_disk(name: &str) -> bool {
    let kinds = ["sd", "nvme", "mmcblk", "vd", "xvd", "hd"];
    kinds.iter().any(|k| name.starts_with(k)) && !(name.contains("boot") || name.contains("rpmb"))
}

struct Found<'a> {
    pci: &'a [PciDevice],
    parts: Vec<Part>,
    drives: Vec<Drive>,
}

impl Found<'_> {
    /// Follows the path of a disk's device, from the computer to it.
    fn disk(&mut self, name: &str, at: &Path) {
        let sectors = read_trim(&at.join("size")).and_then(|s| s.parse::<u64>().ok());
        let bytes = sectors.unwrap_or(0) * 512;
        if bytes == 0 {
            // A card reader with no card.
            return;
        }
        let (parent, mut link, bay) = self.way(at, name);
        if name.starts_with("nvme") {
            let own = |a: &&Path| a.file_name().and_then(|n| n.to_str()).is_some_and(is_pci);
            link = at.ancestors().find(own).and_then(pcie_link);
        }
        self.drives.push(Drive {
            disk: Path::new("/dev").join(name),
            parent,
            link,
            bay,
            bytes,
            model: None,
            serial: None,
            boot: false,
        });
    }

    /// The parts on the way to what is `at` that path, the last of which is
    /// returned, with the link to it and its bay.
    fn way(&mut self, at: &Path, name: &str) -> (String, Option<String>, Option<u32>) {
        let mut dirs: Vec<(&str, &Path)> = at
            .ancestors()
            .filter_map(|a| Some((a.file_name()?.to_str()?, a)))
            .collect();
        dirs.reverse();
        // The last PCI device on the way: a bridge comes before it.
        let last = dirs.iter().rposition(|(dir, _)| is_pci(dir));
        let mut parent = self.controller(last.map(|i| dirs[i]), name);
        let mut link = None;
        let mut bay = None;
        for i in last.map_or(0, |i| i + 1)..dirs.len() {
            let (dir, path) = dirs[i];
            let above = dirs[i.saturating_sub(1)].1;
            if dir.starts_with("expander-") {
                parent = self.expander(dir, path, parent, above);
            } else if dir.starts_with("end_device-") {
                link = sas_link(above);
                let of = path.join("sas_device").join(dir);
                bay = read_trim(&of.join("bay_identifier")).and_then(|b| b.parse().ok());
            } else if ata_port(dir).is_some() {
                if has_multiplier(path) {
                    parent = self.multiplier(dir, parent);
                } else {
                    link = sata_speed(path);
                }
            } else if is_usb_port(dir) {
                // Its interface comes next: this is the disk, or an enclosure
                // of several, which is told once all are seen.
                let end = dirs.get(i + 1).is_some_and(|(next, _)| next.contains(':'));
                parent = self.usb(dir, path, parent, end);
                if end {
                    link = usb_link(path);
                }
            }
        }
        (parent, link, bay)
    }

    fn add(&mut self, part: Part) -> String {
        let id = part.id.clone();
        if !self.parts.iter().any(|p| p.id == id) {
            self.parts.push(part);
        }
        id
    }

    /// The controller a disk is on: a PCI device, or what stands in for one.
    fn controller(&mut self, at: Option<(&str, &Path)>, disk: &str) -> String {
        let plain = |id: &str, name: &str| Part {
            id: id.into(),
            parent: None,
            kind: Kind::Controller,
            name: name.into(),
            about: None,
            link: None,
            at: None,
        };
        // Each NVMe disk is a PCI device itself.
        if disk.starts_with("nvme") {
            return self.add(Part {
                about: Some("Each NVMe disk has its own controller".into()),
                ..plain("pcie", "PCI Express")
            });
        }
        let Some((slot, path)) = at else {
            return self.add(match disk.starts_with("mmcblk") {
                true => plain("cards", "Card reader"),
                false => plain("other", "Virtual disk controller"),
            });
        };
        let short = slot.strip_prefix("0000:").unwrap_or(slot);
        let known = self.pci.iter().find(|d| d.slot == short || d.slot == slot);
        // A SAS card says of itself what it is called.
        let board = sas_board(path);
        let about = known.map(|d| match &board {
            Some(_) => format!("{}, {}", d.class, d.device),
            None => format!("{}, {}", d.class, d.vendor),
        });
        let name = board
            .or_else(|| known.map(|d| d.device.clone()))
            .unwrap_or_else(|| "Controller".into());
        self.add(Part {
            about,
            at: Some(short.to_owned()),
            ..plain(slot, &name)
        })
    }

    fn expander(&mut self, dir: &str, path: &Path, up: String, port: &Path) -> String {
        let of = path.join("sas_expander").join(dir);
        let says = |f: &str| read_trim(&of.join(f)).filter(|w| !w.is_empty());
        self.add(Part {
            id: dir.into(),
            parent: Some(up),
            kind: Kind::Expander,
            name: says("product_id").unwrap_or_else(|| "SAS expander".into()),
            about: says("vendor_id"),
            link: sas_link(port),
            at: None,
        })
    }

    fn multiplier(&mut self, dir: &str, up: String) -> String {
        self.add(Part {
            id: dir.into(),
            parent: Some(up),
            kind: Kind::Multiplier,
            name: "SATA port multiplier".into(),
            about: Some("Its disks share one port".into()),
            link: None,
            at: None,
        })
    }

    /// A USB device on the way to a disk; `end` if nothing follows it. A hub
    /// for USB 3 is two to the computer, one for each generation: they are one
    /// here, the faster half.
    fn usb(&mut self, dir: &str, path: &Path, up: String, end: bool) -> String {
        let twin = usb_twin(dir, path).filter(|(_, its)| !end && speed(its) > speed(path));
        let (id, path) = match &twin {
            Some((id, path)) => (id.as_str(), path.as_path()),
            None => (dir, path),
        };
        let says = |f: &str| read_trim(&path.join(f)).filter(|w| !w.is_empty());
        let (kind, name) = match end {
            true => (Kind::Enclosure, "USB enclosure"),
            false => (Kind::Hub, "USB hub"),
        };
        self.add(Part {
            id: id.to_owned(),
            parent: Some(up),
            kind,
            name: says("product").unwrap_or_else(|| name.into()),
            about: says("manufacturer"),
            link: usb_link(path),
            at: Some(id.to_owned()),
        })
    }

    /// A USB device with one disk is that disk, and no enclosure.
    fn finish(mut self) -> Topology {
        let mut behind: BTreeMap<String, usize> = BTreeMap::new();
        for d in &self.drives {
            *behind.entry(d.parent.clone()).or_default() += 1;
        }
        let alone: BTreeMap<String, String> = self
            .parts
            .iter()
            .filter(|p| p.kind == Kind::Enclosure && behind.get(&p.id).is_none_or(|n| *n < 2))
            .filter_map(|p| Some((p.id.clone(), p.parent.clone()?)))
            .collect();
        for d in &mut self.drives {
            if let Some(up) = alone.get(&d.parent) {
                d.parent.clone_from(up);
            }
        }
        self.parts.retain(|p| !alone.contains_key(&p.id));
        Topology {
            parts: self.parts,
            drives: self.drives,
        }
    }
}

fn read_trim(path: &Path) -> Option<String> {
    Some(std::fs::read_to_string(path).ok()?.trim().to_owned())
}

/// `0000:01:00.0`.
fn is_pci(dir: &str) -> bool {
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    let parts: Vec<&str> = dir.split([':', '.']).collect();
    dir.matches(':').count() == 2
        && matches!(parts[..], [d, b, s, f] if hex(d, 4) && hex(b, 2) && hex(s, 2) && hex(f, 1))
}

/// `2-1.3`: a device on a port of a hub, and not `usb2` or `2-1.3:1.0`.
fn is_usb_port(dir: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    dir.split_once('-')
        .is_some_and(|(bus, ports)| number(bus) && ports.split('.').all(number))
}

/// `ata3`: 3.
fn ata_port(dir: &str) -> Option<u32> {
    dir.strip_prefix("ata")?.parse().ok()
}

/// Whether several disks are on one SATA port: each has a link of its own
/// then (`link3.0`, `link3.1`).
fn has_multiplier(port: &Path) -> bool {
    let mut entries = std::fs::read_dir(port).into_iter().flatten().flatten();
    entries.any(|e| {
        let name = e.file_name();
        let name = name.to_string_lossy();
        name.starts_with("link") && name.contains('.')
    })
}

/// `6.0 Gbps` as `6 Gbit/s`; nothing for `<unknown>`.
fn gigabits(says: &str) -> Option<String> {
    let number: f64 = says.split_whitespace().next()?.parse().ok()?;
    Some(format!("{number} Gbit/s"))
}

fn sata_speed(port: &Path) -> Option<String> {
    let link = format!("link{}", ata_port(port.file_name()?.to_str()?)?);
    let of = port.join(&link).join("ata_link").join(&link);
    gigabits(&read_trim(&of.join("sata_spd"))?)
}

/// The link of a SAS port: how many lanes, and how fast each.
fn sas_link(port: &Path) -> Option<String> {
    let mut lanes = 0;
    let mut rate = None;
    for phy in std::fs::read_dir(port).ok()?.flatten() {
        let name = phy.file_name().into_string().ok()?;
        if !name.starts_with("phy-") {
            continue;
        }
        lanes += 1;
        let of = phy.path().join("sas_phy").join(&name);
        rate = rate.or_else(|| gigabits(&read_trim(&of.join("negotiated_linkrate"))?));
    }
    match lanes {
        0 => None,
        1 => rate,
        n => Some(format!("{n} × {}", rate?)),
    }
}

/// What a SAS card calls itself, by its driver.
fn sas_board(card: &Path) -> Option<String> {
    let mut hosts = std::fs::read_dir(card).ok()?.flatten().filter_map(|e| {
        let name = e.file_name().into_string().ok()?;
        name.starts_with("host").then_some(name)
    });
    let host = hosts.next()?;
    let of = card.join(&host).join("scsi_host").join(&host);
    read_trim(&of.join("board_name")).filter(|n| !n.is_empty())
}

fn speed(usb: &Path) -> f64 {
    let says = read_trim(&usb.join("speed"));
    says.and_then(|s| s.parse().ok()).unwrap_or(0.0)
}

fn usb_link(usb: &Path) -> Option<String> {
    Some(speed(usb)).filter(|s| *s > 0.0).map(usb_speed)
}

/// `8.0 GT/s PCIe` and `4`: `PCIe 3.0 ×4`.
fn pcie_link(device: &Path) -> Option<String> {
    let says = read_trim(&device.join("current_link_speed"))?;
    let rate: f64 = says.split_whitespace().next()?.parse().ok()?;
    let rates = [2.5, 5.0, 8.0, 16.0, 32.0, 64.0];
    let generation = rates.iter().position(|r| (r - rate).abs() < 0.1)? + 1;
    let lanes = read_trim(&device.join("current_link_width"))?;
    Some(format!("PCIe {generation}.0 ×{lanes}"))
}

/// The other half of a USB hub: the kernel says which port of the other
/// generation is the same plug (`peer`), and what is in it.
fn usb_twin(dir: &str, path: &Path) -> Option<(String, PathBuf)> {
    let is_hub = |p: &Path| read_trim(&p.join("bDeviceClass")).as_deref() == Some("09");
    if !is_hub(path) {
        return None;
    }
    let up = path.parent()?;
    let up_name = up.file_name()?.to_str()?;
    // The port is in the interface of the hub above: 2-0:1.0 for the bus.
    let (hub, port) = match dir.rsplit_once('.') {
        Some((_, port)) => (format!("{up_name}:1.0"), format!("{up_name}-port{port}")),
        None => {
            let (bus, port) = dir.split_once('-')?;
            (format!("{bus}-0:1.0"), format!("usb{bus}-port{port}"))
        }
    };
    let peer = up.join(hub).join(port).join("peer").join("device");
    let twin = std::fs::canonicalize(peer).ok()?;
    let name = twin.file_name()?.to_str()?.to_owned();
    is_hub(&twin).then_some((name, twin))
}

/// The tree in lines, for `paritas drives`. `role` says what a disk is used
/// for.
pub fn lines(t: &Topology, role: &dyn Fn(&Path) -> Option<String>) -> Vec<String> {
    let mut out = Vec::new();
    for p in t.parts.iter().filter(|p| p.parent.is_none()) {
        lines_of(t, p, 0, role, &mut out);
    }
    out
}

fn lines_of(
    t: &Topology,
    part: &Part,
    depth: usize,
    role: &dyn Fn(&Path) -> Option<String>,
    out: &mut Vec<String>,
) {
    let more: Vec<&str> = [&part.about, &part.link, &part.at]
        .into_iter()
        .filter_map(|w| w.as_deref())
        .collect();
    let more = match more.is_empty() {
        true => String::new(),
        false => format!("  ({})", more.join(", ")),
    };
    out.push(format!("{}{}{more}", "  ".repeat(depth), part.name));
    let behind = |p: &Part| p.parent.as_deref() == Some(&part.id);
    if !t.drives.iter().any(|d| d.parent == part.id) && !t.parts.iter().any(behind) {
        out.push(format!("{}no disks", "  ".repeat(depth + 1)));
    }
    for d in t.drives.iter().filter(|d| d.parent == part.id) {
        let mut words = vec![crate::notify::human_bytes(d.bytes)];
        words.extend(d.bay.map(|b| format!("bay {b}")));
        words.extend(d.link.clone());
        words.extend(d.model.clone());
        words.push(match role(&d.disk) {
            Some(role) => role,
            None if d.boot => "boot stick".into(),
            None => "unassigned".into(),
        });
        let indent = "  ".repeat(depth + 1);
        out.push(format!(
            "{indent}{}  {}",
            d.disk.display(),
            words.join(", ")
        ));
    }
    for p in t.parts.iter() {
        if behind(p) {
            lines_of(t, p, depth + 1, role, out);
        }
    }
}

#[cfg(all(test, unix))]
#[path = "topology_tests.rs"]
mod tests;
