//! USB devices given to virtual machines, such as a Zigbee stick to Home
//! Assistant.
//!
//! A device is chosen by what it is ([`UsbPick`]): maker and product, and
//! its serial number, or the port it is in where it has none. So it is
//! found again after a restart, or when it is put back in another port.
//!
//! A machine's sandbox lets it open that one device and no other: the
//! device's node, which is another each time it is plugged in. So the
//! server, not QEMU, looks for a device that comes back, and hands it over
//! ([`crate::vms::Vms::watch_usb`]).
//!
//! Hubs and anything that stores are never offered, nor taken when asked
//! for by hand: among them are the array's disks and the boot stick.

use crate::hardware::UsbDevice;
use serde::{Deserialize, Serialize};

/// The most devices one machine is given.
pub const MOST: usize = 8;

/// A USB device a machine is given.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UsbPick {
    /// `vendor:product`: `10c4:ea60`.
    pub id: String,
    /// Its serial number, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// For one without: the port it was in (`1-1.3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    /// What it calls itself, to show while it is not there.
    #[serde(default)]
    pub name: String,
}

/// A device that can be given to a machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbChoice {
    /// How it is chosen.
    #[serde(flatten)]
    pub pick: UsbPick,
    /// The port it is in now.
    pub at: String,
    /// What the server itself uses it as (`cp210x`, `r8152`), which ends
    /// while a machine has it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drivers: Vec<String>,
}

/// Whether a machine may have `d`.
pub fn may_give(d: &UsbDevice) -> bool {
    let hub = d.port.starts_with("usb")
        || d.class.as_deref() == Some("Hub")
        || d.drivers.iter().any(|x| x == "hub");
    let storage = d.storage || d.drivers.iter().any(|x| x == "usb-storage" || x == "uas");
    !hub && !storage && d.bus > 0 && d.device > 0
}

/// What a device calls itself.
fn name(d: &UsbDevice) -> String {
    let words: Vec<&str> = [d.vendor.as_deref(), d.product.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .collect();
    let mut name = words.join(" ");
    // Some say their maker's name twice.
    if let [maker, product] = words[..] {
        if product.starts_with(maker) {
            name = product.to_string();
        }
    }
    let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
    if name.is_empty() {
        format!("USB device {}", d.id)
    } else {
        name
    }
}

/// The devices machines can be given, of all there are.
pub fn choices(devices: &[UsbDevice]) -> Vec<UsbChoice> {
    let mut out: Vec<UsbChoice> = devices
        .iter()
        .filter(|d| may_give(d))
        .map(|d| {
            // A number two devices share (makers do not always set it)
            // tells them apart no better than none.
            let alone = |s: &String| {
                devices
                    .iter()
                    .filter(|o| o.id == d.id && o.serial.as_ref() == Some(s))
                    .count()
                    == 1
            };
            let serial = d.serial.clone().filter(alone);
            UsbChoice {
                pick: UsbPick {
                    id: d.id.clone(),
                    port: serial.is_none().then(|| d.port.clone()),
                    serial,
                    name: name(d),
                },
                at: d.port.clone(),
                drivers: d.drivers.clone(),
            }
        })
        .collect();
    out.sort_by(|a, b| (&a.pick.name, &a.at).cmp(&(&b.pick.name, &b.at)));
    out
}

impl UsbPick {
    /// Checks its words.
    pub fn check(&self) -> Result<(), String> {
        let hex = |s: &str| s.len() == 4 && s.chars().all(|c| c.is_ascii_hexdigit());
        let id = self
            .id
            .split_once(':')
            .is_some_and(|(v, p)| hex(v) && hex(p));
        let plain = |s: &str| s.len() <= 200 && !s.chars().any(char::is_control);
        let port = self.port.as_ref().is_none_or(|p| {
            p.len() < 40 && p.chars().all(|c| c.is_ascii_digit() || "-.".contains(c))
        });
        if id && port && plain(&self.name) && self.serial.as_ref().is_none_or(|s| plain(s)) {
            Ok(())
        } else {
            Err(format!("{:?} is not a USB device", self.id))
        }
    }

    /// The device it means, among those there are, if a machine may have it.
    pub fn find<'a>(&self, devices: &'a [UsbDevice]) -> Option<&'a UsbDevice> {
        let mut same = devices
            .iter()
            .filter(|d| d.id.eq_ignore_ascii_case(&self.id));
        let found = match (&self.serial, &self.port) {
            (Some(s), _) => same.find(|d| d.serial.as_ref() == Some(s)),
            (None, port) => {
                let same: Vec<&UsbDevice> = same.collect();
                let there = same.iter().find(|d| Some(&d.port) == port.as_ref());
                // Moved to another port: it is the one, if there is one.
                there
                    .copied()
                    .or_else(|| (same.len() == 1).then(|| same[0]))
            }
        };
        found.filter(|d| may_give(d))
    }
}

/// The node of `d`, which programs open it by.
pub fn node(d: &UsbDevice) -> String {
    format!("/dev/bus/usb/{:03}/{:03}", d.bus, d.device)
}

/// The name of a machine's `n`th device in QEMU.
pub fn qemu_id(n: usize) -> String {
    format!("usb-given{n}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(port: &str, id: &str, serial: Option<&str>) -> UsbDevice {
        UsbDevice {
            port: port.into(),
            bus: 1,
            device: 5,
            id: id.into(),
            serial: serial.map(str::to_string),
            vendor: Some("Silicon Labs".into()),
            product: Some("CP2102N".into()),
            ..UsbDevice::default()
        }
    }

    #[test]
    fn disks_and_hubs_are_never_given() {
        let stick = device("1-2", "10c4:ea60", Some("A1"));
        assert!(may_give(&stick));
        let with = |f: &dyn Fn(&mut UsbDevice)| {
            let mut d = stick.clone();
            f(&mut d);
            d
        };
        for no in [
            with(&|d| d.port = "usb1".into()),
            with(&|d| d.class = Some("Hub".into())),
            with(&|d| d.drivers = vec!["uas".into()]),
            with(&|d| d.drivers = vec!["cdc_acm".into(), "usb-storage".into()]),
            // Storage no driver took, or beside something else.
            with(&|d| d.storage = true),
        ] {
            assert!(!may_give(&no), "{no:?}");
            assert!(choices(std::slice::from_ref(&no)).is_empty());
            let pick = UsbPick {
                id: no.id.clone(),
                serial: no.serial.clone(),
                ..UsbPick::default()
            };
            assert_eq!(pick.find(&[no]), None, "nor by hand");
        }
    }

    #[test]
    fn found_again_by_what_they_are() {
        let all = [
            device("1-1", "10c4:ea60", Some("A1")),
            device("1-2", "10c4:ea60", Some("B2")),
            device("1-3", "0403:6001", None),
        ];
        let c = choices(&all);
        assert_eq!(c.len(), 3);
        for choice in &c {
            assert_eq!(choice.pick.find(&all).unwrap().port, choice.at);
        }
        let b = c.iter().find(|c| c.at == "1-2").unwrap().pick.clone();
        assert_eq!((b.serial.as_deref(), &b.port), (Some("B2"), &None));
        assert_eq!(b.name, "Silicon Labs CP2102N");
        // By its number wherever it is; not another of its kind.
        let moved = [device("2-4", "10c4:ea60", Some("B2")), all[0].clone()];
        assert_eq!(b.find(&moved).unwrap().port, "2-4");
        assert_eq!(b.find(&all[..1]), None);
        // Without one: its port, or the only one of its kind.
        let f = c.iter().find(|c| c.at == "1-3").unwrap().pick.clone();
        assert_eq!(f.port.as_deref(), Some("1-3"));
        assert_eq!(
            f.find(&[device("3-1", "0403:6001", None)]).unwrap().port,
            "3-1"
        );
        let two = [
            device("3-1", "0403:6001", None),
            device("3-2", "0403:6001", None),
        ];
        assert_eq!(f.find(&two), None, "which one is not known");
        // Two with the same number go by their ports.
        let same = [
            device("1-1", "1a86:7523", Some("0")),
            device("1-2", "1a86:7523", Some("0")),
        ];
        assert!(choices(&same).iter().all(|c| c.pick.serial.is_none()));
    }

    #[test]
    fn words_that_are_not_devices() {
        let pick = |id: &str, port: Option<&str>| UsbPick {
            id: id.into(),
            port: port.map(str::to_string),
            ..UsbPick::default()
        };
        assert!(pick("10c4:ea60", Some("1-1.3")).check().is_ok());
        for bad in ["", "10c4", "10c4:ea6", "10c4:ea60,x=y", "zzzz:0000"] {
            assert!(pick(bad, None).check().is_err(), "{bad}");
        }
        assert!(pick("10c4:ea60", Some("../x")).check().is_err());
        assert_eq!(
            node(&device("1-1", "10c4:ea60", None)),
            "/dev/bus/usb/001/005"
        );
    }
}
