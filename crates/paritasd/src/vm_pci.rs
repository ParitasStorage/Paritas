//! PCI and PCIe devices given to virtual machines (VFIO): a graphics card
//! to a media server, a network card to a router.
//!
//! The hardware isolates devices from each other in IOMMU groups, so a
//! device is given with the rest of its group: a graphics card with its
//! HDMI audio. While a machine has them the server does not; it has them
//! back once the machine is off.
//!
//! The server must not saw off its own branch, so a group is refused
//! ([`Choice::refused`]) with a disk behind any of it, be it in a USB port
//! (the array's disks and the boot stick are among them), with the only
//! way onto the network, with the server's own screen, or with a part of
//! the mainboard in use. That is looked at again whenever a machine
//! starts, as disks and cables move.

use crate::hardware::PciDevice;
use crate::system::Interface;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// The most devices one machine is given.
pub const MOST: usize = 8;
/// The driver that holds devices for machines.
pub const DRIVER: &str = "vfio-pci";
/// Why there are none to give.
pub const NO_IOMMU: &str = "the processor's or the mainboard's IOMMU is off or missing: turn on \
     VT-d (Intel) or AMD-Vi, often called IOMMU, in the server's BIOS";

/// A device a machine is given, with its IOMMU group.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PciPick {
    /// Where it is: `0000:01:00.0`.
    pub slot: String,
    /// `vendor:device`: `10de:1b80`. Another card put in its slot is not it.
    pub id: String,
    /// Its name, to show while it is not there.
    #[serde(default)]
    pub name: String,
}

/// A group of devices, and whether a machine can have it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// Its main device, by which it is chosen.
    #[serde(flatten)]
    pub pick: PciPick,
    /// What that is: `VGA compatible controller`.
    #[serde(default)]
    pub class: String,
    /// The devices that go with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<String>,
    /// What the server loses with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Why no machine can have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// A device as the kernel has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Part {
    /// Where it is, with its domain.
    pub slot: String,
    /// `vendor:device`.
    pub id: String,
    /// Its class code, `0300`.
    pub class: String,
    /// The driver bound to it.
    pub driver: Option<String>,
    /// Its IOMMU group, if the IOMMU covers it.
    pub group: Option<u32>,
    /// The firmware drew on it: the server's own screen.
    pub screen: bool,
    /// The disks behind it.
    pub disks: Vec<String>,
    /// The network interfaces behind it.
    pub interfaces: Vec<String>,
}

/// The PCI devices, by the kernel's files under `sys`.
pub fn parts_at(sys: &Path) -> Vec<Part> {
    let read = |p: &Path| {
        std::fs::read_to_string(p)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let name = |p: &Path| {
        let link = std::fs::read_link(p).ok()?;
        Some(link.file_name()?.to_string_lossy().into_owned())
    };
    // What there is of a kind, and where each is on the buses.
    let list = |dir: &str| -> Vec<(String, String)> {
        std::fs::read_dir(sys.join(dir))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let at = std::fs::read_link(e.path()).ok()?;
                Some((
                    e.file_name().to_string_lossy().into_owned(),
                    at.to_string_lossy().into_owned(),
                ))
            })
            .collect()
    };
    let mut disks = list("block");
    // An NVMe disk's own entry may not say which controller it is behind
    // (with native multipath it is "virtual"): the controller's does.
    disks.extend(list("class/nvme"));
    let nets = list("class/net");
    let behind = |all: &[(String, String)], slot: &str| {
        let part = format!("/{slot}/");
        let mut found: Vec<String> = all
            .iter()
            .filter(|(_, at)| at.contains(&part))
            .map(|(n, _)| n.clone())
            .collect();
        found.sort();
        found
    };
    let mut out: Vec<Part> = std::fs::read_dir(sys.join("bus/pci/devices"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let slot = e.file_name().to_string_lossy().into_owned();
            let dir = e.path();
            let hex = |f: &str| read(&dir.join(f)).trim_start_matches("0x").to_string();
            Part {
                id: format!("{}:{}", hex("vendor"), hex("device")),
                class: hex("class").chars().take(4).collect(),
                driver: name(&dir.join("driver")),
                group: name(&dir.join("iommu_group")).and_then(|g| g.parse().ok()),
                screen: read(&dir.join("boot_vga")) == "1",
                disks: behind(&disks, &slot),
                interfaces: behind(&nets, &slot),
                slot,
            }
        })
        .collect();
    out.sort_by(|a, b| a.slot.cmp(&b.slot));
    out
}

/// How much a class of device is what one means by a card: lower is more;
/// `None` for parts of the mainboard, which are not offered.
fn rank(class: &str) -> Option<usize> {
    const OFFERED: [&str; 14] = [
        "03", "12", "0b40", "02", "0d", "01", "0c03", "04", "0700", "0701", "0702", "0703", "10",
        "09",
    ];
    OFFERED.iter().position(|c| class.starts_with(c))
}

fn bridge(p: &Part) -> bool {
    p.class.starts_with("06")
}

/// Why the server cannot do without `group`, if it cannot.
fn refusal(group: &[&Part], interfaces: &[Interface]) -> Option<String> {
    let disks: Vec<&str> = group
        .iter()
        .flat_map(|p| p.disks.iter().map(String::as_str))
        .collect();
    if !disks.is_empty() {
        return Some(format!("disks are behind it: {}", disks.join(", ")));
    }
    if group.iter().any(|p| p.screen) {
        return Some("it draws the server's own screen".into());
    }
    let board =
        |p: &&&Part| rank(&p.class).is_none() && p.driver.as_deref().is_some_and(|d| d != DRIVER);
    if let Some(p) = group.iter().find(board) {
        return Some(format!(
            "the hardware cannot part it from the mainboard's {} ({}), which the server uses",
            p.slot,
            p.driver.as_deref().unwrap_or_default()
        ));
    }
    if group.iter().any(|p| p.group.is_none()) {
        return Some("the IOMMU does not cover it".into());
    }
    // A VLAN's interface goes with the one it is over.
    let ours = |i: &Interface| {
        let over = i.vlan.as_ref().map_or(&i.name, |v| &v.interface);
        group.iter().any(|p| p.interfaces.contains(over))
    };
    // An address nobody gave (169.254…) leads nowhere; `ip` leaves it out.
    let reached = |i: &&Interface| i.addresses.iter().any(|a| !a.starts_with("169.254."));
    let (gone, left): (Vec<&Interface>, Vec<&Interface>) =
        interfaces.iter().filter(|i| i.up).partition(|i| ours(i));
    // Machines that start with the system may do so before anything has its
    // address: then a link has to do.
    let stays = if gone.iter().any(reached) {
        left.iter().any(reached)
    } else {
        !left.is_empty()
    };
    if !gone.is_empty() && !stays {
        return Some("it is the server's only way onto the network".into());
    }
    None
}

/// The devices of the group `slot` is in, without bridges.
pub fn group_of<'a>(parts: &'a [Part], slot: &str) -> Vec<&'a Part> {
    let Some(one) = parts.iter().find(|p| p.slot == slot) else {
        return Vec::new();
    };
    parts
        .iter()
        .filter(|p| !bridge(p) && (p.slot == slot || (p.group.is_some() && p.group == one.group)))
        .collect()
}

/// Every group there is to choose from, or to say why not of.
pub fn choices(parts: &[Part], names: &[PciDevice], interfaces: &[Interface]) -> Vec<Choice> {
    let named = |p: &Part| {
        let found = names
            .iter()
            .find(|n| full_slot(&n.slot).as_deref() == Some(&p.slot));
        found.map_or_else(
            || (format!("PCI device {}", p.id), String::new()),
            |n| (format!("{} {}", n.vendor, n.device), n.class.clone()),
        )
    };
    let mut groups: BTreeMap<String, Vec<&Part>> = BTreeMap::new();
    for p in parts.iter().filter(|p| !bridge(p)) {
        let key = p.group.map_or(p.slot.clone(), |g| format!("group {g}"));
        groups.entry(key).or_default().push(p);
    }
    let mut out: Vec<Choice> = groups
        .into_values()
        .filter_map(|group| {
            let main = group
                .iter()
                .filter(|p| rank(&p.class).is_some())
                .min_by_key(|p| (rank(&p.class), &p.slot))?;
            let (name, class) = named(main);
            let lost: Vec<String> = interfaces
                .iter()
                .filter(|i| group.iter().any(|p| p.interfaces.contains(&i.name)))
                .map(|i| match i.addresses.first() {
                    Some(a) => format!("{} ({a})", i.name),
                    None => i.name.clone(),
                })
                .collect();
            Some(Choice {
                pick: PciPick {
                    slot: main.slot.clone(),
                    id: main.id.clone(),
                    name,
                },
                class,
                with: group
                    .iter()
                    .filter(|p| p.slot != main.slot)
                    .map(|p| named(p).0)
                    .collect(),
                note: (!lost.is_empty())
                    .then(|| format!("the server uses it as {}", lost.join(", "))),
                refused: refusal(&group, interfaces),
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (a.refused.is_some(), &a.pick.slot).cmp(&(b.refused.is_some(), &b.pick.slot))
    });
    out
}

/// `01:00.0`, as lspci shortens it, or `0000:01:00.0`: the whole address.
pub fn full_slot(slot: &str) -> Option<String> {
    let whole = match slot.matches(':').count() {
        1 => format!("0000:{slot}"),
        _ => slot.to_string(),
    }
    .to_ascii_lowercase();
    let (rest, function) = whole.split_once('.')?;
    let parts: Vec<&str> = rest.split(':').collect();
    let hex = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit());
    let ok = parts.len() == 3
        && (4..=8).contains(&parts[0].len())
        && parts[1].len() == 2
        && parts[2].len() == 2
        && parts.iter().all(|p| hex(p))
        && matches!(function.as_bytes(), [b'0'..=b'7']);
    ok.then_some(whole)
}

impl PciPick {
    /// Checks its words.
    pub fn check(&self) -> Result<(), String> {
        let hex = |s: &str| s.len() == 4 && s.chars().all(|c| c.is_ascii_hexdigit());
        let id = self
            .id
            .split_once(':')
            .is_some_and(|(v, d)| hex(v) && hex(d));
        let name = self.name.len() <= 300 && !self.name.chars().any(char::is_control);
        if id && name && full_slot(&self.slot).as_deref() == Some(&self.slot) {
            Ok(())
        } else {
            Err(format!("{:?} is not a PCI device", self.slot))
        }
    }

    /// The devices a machine is given for it now: its group's.
    pub fn take<'a>(
        &self,
        parts: &'a [Part],
        interfaces: &[Interface],
    ) -> Result<Vec<&'a Part>, String> {
        let there = parts
            .iter()
            .any(|p| p.slot == self.slot && p.id.eq_ignore_ascii_case(&self.id));
        if !there {
            return Err(format!(
                "{} is not in its slot ({}): take it from the machine, or put it back",
                self.name, self.slot
            ));
        }
        if parts.iter().all(|p| p.group.is_none()) {
            return Err(NO_IOMMU.into());
        }
        let group = group_of(parts, &self.slot);
        match refusal(&group, interfaces) {
            Some(why) => Err(format!("{} stays with the server: {why}", self.name)),
            None => Ok(group),
        }
    }
}

/// QEMU's arguments for `groups` of devices: each card in a port of its
/// own, its functions together as they are on the card.
pub fn qemu_args(groups: &[Vec<String>]) -> Vec<String> {
    let card = |s: &str| s.split('.').next().unwrap_or_default().to_string();
    let mut cards: Vec<Vec<&str>> = Vec::new();
    for slot in groups.iter().flatten() {
        match cards.last_mut().filter(|c| card(c[0]) == card(slot)) {
            Some(c) => c.push(slot),
            None => cards.push(vec![slot]),
        }
    }
    let mut args = Vec::new();
    for (n, functions) in cards.iter().enumerate() {
        let port = n + 1;
        args.push("-device".to_string());
        args.push(format!(
            "pcie-root-port,id=given{n},chassis={port},slot={port}"
        ));
        for (f, slot) in functions.iter().enumerate() {
            let more = if f == 0 && functions.len() > 1 {
                ",multifunction=on"
            } else {
                ""
            };
            args.push("-device".to_string());
            args.push(format!(
                "vfio-pci,host={slot},bus=given{n},addr=0x0.{f:x}{more}"
            ));
        }
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(slot: &str, class: &str, group: u32, driver: &str) -> Part {
        Part {
            slot: format!("0000:{slot}"),
            id: "10de:1b80".into(),
            class: class.into(),
            driver: Some(driver.to_string()).filter(|d| !d.is_empty()),
            group: Some(group),
            ..Part::default()
        }
    }

    fn interface(name: &str, address: &str) -> Interface {
        Interface {
            name: name.into(),
            mac: "52:54:00:00:00:01".into(),
            up: true,
            addresses: vec![address.into()],
            gateway: None,
            vlan: None,
        }
    }

    fn pick(slot: &str) -> PciPick {
        PciPick {
            slot: format!("0000:{slot}"),
            id: "10de:1b80".into(),
            name: "Card".into(),
        }
    }

    #[test]
    fn what_the_server_keeps() {
        let mut disks = part("00:17.0", "0106", 5, "ahci");
        disks.disks = vec!["sda".into()];
        let mut usb = part("00:14.0", "0c03", 4, "xhci_hcd");
        usb.disks = vec!["sdb".into()];
        let mut screen = part("00:02.0", "0300", 1, "i915");
        screen.screen = true;
        let mut lan = part("02:00.0", "0200", 12, "igc");
        lan.interfaces = vec!["enp2s0".into()];
        let mut lan2 = part("03:00.0", "0200", 13, "igc");
        lan2.interfaces = vec!["enp3s0".into()];
        let parts = vec![
            part("00:01.0", "0604", 2, "pcieport"),
            screen,
            usb,
            disks,
            // Sound the hardware cannot part from the mainboard's own bus.
            part("00:1f.0", "0601", 9, "lpc_ich"),
            part("00:1f.3", "0403", 9, "snd_hda_intel"),
            part("00:1f.4", "0c05", 9, "i801_smbus"),
            // A graphics card with its sound, behind a bridge.
            part("01:00.0", "0300", 2, "nouveau"),
            part("01:00.1", "0403", 2, "snd_hda_intel"),
            lan,
            lan2,
        ];
        let both = [
            interface("enp2s0", "192.168.1.5/24"),
            interface("enp3s0", "192.168.2.5/24"),
        ];
        let all = choices(&parts, &[], &both);
        let words: Vec<(&str, Option<&str>)> = all
            .iter()
            .map(|c| (&c.pick.slot[5..], c.refused.as_deref()))
            .collect();
        assert_eq!(words[0], ("01:00.0", None));
        assert_eq!(all[0].with.len(), 1);
        assert_eq!(words[1..3], [("02:00.0", None), ("03:00.0", None)]);
        let note = all[1].note.as_ref().unwrap();
        assert!(note.contains("enp2s0 (192.168.1.5/24)"), "{note}");
        for (slot, why) in [
            ("00:02.0", "screen"),
            ("00:14.0", "sdb"),
            ("00:17.0", "sda"),
            ("00:1f.3", "i801_smbus"),
        ] {
            let found = words.iter().find(|(s, _)| *s == slot).unwrap();
            assert!(found.1.unwrap().contains(why), "{found:?}");
        }
        assert_eq!(words.len(), 7);

        // The last way onto the network stays: also when the other has an
        // address nobody gave it, or is a VLAN over the same card.
        assert!(pick("02:00.0").take(&parts, &both).is_ok());
        let alone = [both[0].clone(), interface("enp3s0", "169.254.7.7/16")];
        let e = pick("02:00.0").take(&parts, &alone).unwrap_err();
        assert!(e.contains("only way"), "{e}");
        assert!(pick("03:00.0").take(&parts, &alone).is_ok());
        let mut cabled = both.clone();
        cabled[1].addresses.clear();
        assert!(pick("02:00.0").take(&parts, &cabled).is_err());
        assert!(pick("03:00.0").take(&parts, &cabled).is_ok());
        let mut vlan = interface("enp2s0.20", "10.0.20.5/24");
        vlan.vlan = Some(crate::system::VlanOf {
            id: 20,
            interface: "enp2s0".into(),
        });
        let tagged = [both[0].clone(), vlan];
        assert!(pick("02:00.0").take(&parts, &tagged).is_err());
        let mut early = both.clone();
        early.iter_mut().for_each(|i| i.addresses.clear());
        assert!(pick("02:00.0").take(&parts, &early).is_ok());
        early[1].up = false;
        assert!(pick("02:00.0").take(&parts, &early).is_err());

        // A whole group is taken; not what is gone, or something else now.
        let gpu = pick("01:00.0").take(&parts, &both).unwrap();
        let slots: Vec<&str> = gpu.iter().map(|p| p.slot.as_str()).collect();
        assert_eq!(slots, ["0000:01:00.0", "0000:01:00.1"]);
        assert!(pick("09:00.0").take(&parts, &both).is_err());
        let mut other = pick("01:00.0");
        other.id = "1002:67df".into();
        let e = other.take(&parts, &both).unwrap_err();
        assert!(e.contains("not in its slot"), "{e}");
        let none: Vec<Part> = parts
            .iter()
            .map(|p| Part {
                group: None,
                ..p.clone()
            })
            .collect();
        assert_eq!(pick("01:00.0").take(&none, &both), Err(NO_IOMMU.into()));
    }

    #[test]
    fn slots_and_arguments() {
        assert_eq!(full_slot("01:00.0").as_deref(), Some("0000:01:00.0"));
        assert_eq!(full_slot("10000:E1:00.0").as_deref(), Some("10000:e1:00.0"));
        for bad in [
            "",
            "01:00",
            "1:0.0",
            "01:00.8",
            "0000:01:00.0,x=y",
            "../../x.0",
        ] {
            assert_eq!(full_slot(bad), None, "{bad}");
        }
        assert!(pick("01:00.0").check().is_ok());
        assert!(pick("01:00.0,x").check().is_err());
        let groups = [
            vec!["0000:01:00.0".to_string(), "0000:01:00.1".into()],
            vec!["0000:03:00.0".into()],
        ];
        assert_eq!(
            qemu_args(&groups).join(" "),
            "-device pcie-root-port,id=given0,chassis=1,slot=1 \
             -device vfio-pci,host=0000:01:00.0,bus=given0,addr=0x0.0,multifunction=on \
             -device vfio-pci,host=0000:01:00.1,bus=given0,addr=0x0.1 \
             -device pcie-root-port,id=given1,chassis=2,slot=2 \
             -device vfio-pci,host=0000:03:00.0,bus=given1,addr=0x0.0"
        );
    }

    #[cfg(unix)]
    #[test]
    fn from_the_kernels_files() {
        use std::os::unix::fs::symlink;
        let sys = std::env::temp_dir().join(format!("paritas-pci-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sys);
        for (slot, class, group) in [
            ("0000:01:00.0", "0x010802", "7"),
            ("0000:02:00.0", "0x020000", "8"),
        ] {
            let dir = sys.join("bus/pci/devices").join(slot);
            std::fs::create_dir_all(&dir).unwrap();
            for (f, v) in [
                ("vendor", "0x8086\n"),
                ("device", "0x15f3\n"),
                ("class", class),
            ] {
                std::fs::write(dir.join(f), v).unwrap();
            }
            symlink("../../../bus/pci/drivers/some", dir.join("driver")).unwrap();
            let group = format!("../../../kernel/iommu_groups/{group}");
            symlink(group, dir.join("iommu_group")).unwrap();
        }
        for (at, to) in [
            // With multipath, only the controller says where the disk is.
            (
                "block/nvme0n1",
                "../devices/virtual/nvme-subsystem/nvme-subsys0/nvme0n1",
            ),
            (
                "class/nvme/nvme0",
                "../../devices/pci0000:00/0000:00:1d.0/0000:01:00.0/nvme/nvme0",
            ),
            (
                "class/net/enp2s0",
                "../../devices/pci0000:00/0000:02:00.0/net/enp2s0",
            ),
        ] {
            std::fs::create_dir_all(sys.join(at).parent().unwrap()).unwrap();
            symlink(to, sys.join(at)).unwrap();
        }
        let parts = parts_at(&sys);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].id, "8086:15f3");
        assert_eq!(parts[0].class, "0108");
        assert_eq!(parts[0].group, Some(7));
        assert_eq!(parts[0].driver.as_deref(), Some("some"));
        assert_eq!(parts[0].disks, ["nvme0"]);
        assert_eq!(parts[1].interfaces, ["enp2s0"]);
        std::fs::remove_dir_all(&sys).unwrap();
    }
}
