//! The hardware, as the web interface's Hardware pages show it and the
//! diagnostics report lists it: the system (processor, memory, board,
//! firmware, sensors), its PCI and USB devices with their drivers, and the
//! kernel's messages (what `dmesg` shows).
//!
//! Read from `/proc` and `/sys`, `lspci` (for the PCI names) and
//! `/dev/kmsg`. Serial numbers and the board's UUID are never read.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// The system at a glance.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Overview {
    /// The kernel's release (`uname -r`).
    pub kernel: Option<String>,
    /// The processor architecture this program was built for.
    pub architecture: String,
    /// How the system started: `UEFI` or `BIOS`.
    pub firmware: Option<String>,
    /// Seconds since the system started.
    pub uptime: Option<u64>,
    /// The processor's model.
    pub cpu: Option<String>,
    /// Its cores.
    pub cores: Option<u32>,
    /// Its threads (logical processors).
    pub threads: Option<u32>,
    /// The memory, in bytes.
    pub memory: Option<u64>,
    /// The memory available, in bytes.
    pub memory_available: Option<u64>,
    /// The system's maker and model, from the firmware (DMI).
    pub system: Option<String>,
    /// The mainboard's maker and model.
    pub board: Option<String>,
    /// The firmware's maker, version and date.
    pub bios: Option<String>,
    /// Temperatures, fan speeds and voltages.
    pub sensors: Vec<Sensor>,
}

/// A sensor reading, from `/sys/class/hwmon`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Sensor {
    /// The chip (its driver's name: `coretemp`, `nvme`, `it8613`).
    pub chip: String,
    /// The reading's label (`Package id 0`, `fan1`).
    pub label: String,
    /// `temperature` (°C), `fan` (RPM) or `voltage` (V).
    pub kind: String,
    /// The value, in those units.
    pub value: f64,
}

/// A PCI device.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct PciDevice {
    /// Its address (`0000:00:1f.2`, shown without the domain when 0).
    pub slot: String,
    /// What it is (`SATA controller`).
    pub class: String,
    /// The class code (`0106`).
    pub class_id: String,
    /// The maker.
    pub vendor: String,
    /// The device.
    pub device: String,
    /// `vendor:device` (`8086:1d02`).
    pub id: String,
    /// The card or board maker's name for it, when it differs.
    pub subsystem: Option<String>,
    /// Its revision.
    pub revision: Option<String>,
    /// The driver bound to it.
    pub driver: Option<String>,
    /// The modules that can drive it.
    pub modules: Vec<String>,
}

/// A USB device.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct UsbDevice {
    /// Its port path (`1-1.3`; `usb1` for a root hub).
    pub port: String,
    /// The bus and device numbers, as `lsusb` shows them.
    pub bus: u32,
    /// The device number on its bus.
    pub device: u32,
    /// `vendor:product` (`152d:0578`).
    pub id: String,
    /// The maker, as the device names itself.
    pub vendor: Option<String>,
    /// The product, as the device names itself.
    pub product: Option<String>,
    /// The link speed in Mbit/s (1.5, 12, 480, 5000, 10000, 20000).
    pub speed: Option<f64>,
    /// The USB version it speaks (`3.20`).
    pub version: Option<String>,
    /// What it is, from its class or its interfaces' (`Mass storage`, `Hub`).
    pub class: Option<String>,
    /// The drivers bound to its interfaces (`uas`, `usb-storage`, `hub`).
    pub drivers: Vec<String>,
    /// Its serial number, if it has one: for telling devices apart in the
    /// server ([`crate::vm_usb`]), and never sent with the hardware.
    #[serde(skip)]
    pub serial: Option<String>,
    /// Whether any of its interfaces is one of storage.
    #[serde(default)]
    pub storage: bool,
}

/// Everything on the Hardware pages but the kernel's messages.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Hardware {
    /// The system.
    pub overview: Overview,
    /// The PCI devices, by address.
    pub pci: Vec<PciDevice>,
    /// The USB devices, by port.
    pub usb: Vec<UsbDevice>,
    /// What could not be read (`lspci` missing, say).
    pub errors: Vec<String>,
    /// The devices that no driver runs, though the server cannot use them
    /// without: disks' and network controllers, and the like.
    #[serde(default)]
    pub without_driver: Vec<String>,
}

/// The devices in `pci` and `usb` that need a driver and have none, in words,
/// with their IDs. Not those that work without one, or are of no use to a
/// server: bridges, sensors, sound, the processor's own parts.
pub fn without_driver(pci: &[PciDevice], usb: &[UsbDevice]) -> Vec<String> {
    let needs = |class: &str| {
        // Storage, network, graphics; USB and SD card controllers.
        ["01", "02", "03"].iter().any(|c| class.starts_with(c)) || ["0c03", "0805"].contains(&class)
    };
    let pci = pci
        .iter()
        .filter(|d| d.driver.is_none() && needs(&d.class_id))
        .map(|d| format!("{} {} ({}, {})", d.vendor, d.device, d.class, d.id));
    let usb = usb
        .iter()
        .filter(|d| d.drivers.is_empty() && (d.storage || is_network(d)))
        .map(|d| {
            let name = [d.vendor.as_deref(), d.product.as_deref()];
            let name: Vec<&str> = name.into_iter().flatten().collect();
            let name = if name.is_empty() {
                "a USB device".into()
            } else {
                name.join(" ")
            };
            let class = d.class.as_deref().unwrap_or("USB");
            format!("{name} ({class}, USB {})", d.id)
        });
    pci.chain(usb).collect()
}

/// Whether a USB device names itself as a network adapter: those of a maker's
/// own class say nothing else.
fn is_network(d: &UsbDevice) -> bool {
    let product = d.product.as_deref().unwrap_or("").to_ascii_lowercase();
    ["ethernet", " lan", "gbe", "2.5g"]
        .iter()
        .any(|w| product.contains(w))
}

/// What is new among `found` (as [`without_driver`] has it) since the last
/// time, kept in `file`: `None` if there is nothing to tell.
pub fn undriven_news(file: &Path, found: &[String]) -> Option<(String, String)> {
    let told: Vec<String> = crate::record::load(file).unwrap_or_default();
    if told == found {
        return None;
    }
    let text = serde_json::to_vec_pretty(found).expect("serialises");
    if let Err(e) = crate::record::save(file, &text) {
        eprintln!("paritasd: {}: {e}", file.display());
    }
    let new: Vec<&str> = found
        .iter()
        .filter(|f| !told.contains(f))
        .map(String::as_str)
        .collect();
    (!new.is_empty()).then(|| {
        (
            match new.len() {
                1 => "A device has no driver".to_string(),
                n => format!("{n} devices have no driver"),
            },
            format!(
                "The system cannot use {}. Please report this, with the report from Settings \
                 \u{203a} Diagnostics, so that the driver can be added.",
                new.join("; ")
            ),
        )
    })
}

/// One of the kernel's messages.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct KernelMessage {
    /// Its sequence number.
    pub seq: u64,
    /// Its level: 0 emergency, 1 alert, 2 critical, 3 error, 4 warning,
    /// 5 notice, 6 info, 7 debug.
    pub level: u8,
    /// Seconds since the system started.
    pub time: f64,
    /// The message.
    pub text: String,
}

/// The kernel's messages since the system started (as many as its buffer
/// still holds).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct KernelLog {
    /// When the system started, in seconds since 1970 (to turn the
    /// messages' times into clock times).
    pub boot_time: u64,
    /// The messages, oldest first.
    pub messages: Vec<KernelMessage>,
}

/// The names of the levels, from 0.
pub const LEVELS: [&str; 8] = [
    "emergency",
    "alert",
    "critical",
    "error",
    "warning",
    "notice",
    "info",
    "debug",
];

/// The most kernel messages kept (the buffer rarely holds more).
pub const MAX_MESSAGES: usize = 20_000;

fn read_trim(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// Placeholders firmware writes where a name belongs.
fn real_name(s: Option<String>) -> Option<String> {
    let s = s?;
    let lower = s.to_ascii_lowercase();
    const BLANK: [&str; 7] = [
        "to be filled by o.e.m.",
        "default string",
        "system product name",
        "system manufacturer",
        "not applicable",
        "none",
        "o.e.m.",
    ];
    (!BLANK.contains(&lower.as_str())).then_some(s)
}

fn join_names(a: Option<String>, b: Option<String>) -> Option<String> {
    match (real_name(a), real_name(b)) {
        (Some(a), Some(b)) if b.starts_with(&a) => Some(b),
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (a, b) => a.or(b),
    }
}

/// The overview, from the files under `root` (`/` but in tests).
pub fn overview_at(root: &Path) -> Overview {
    let mut o = Overview {
        architecture: std::env::consts::ARCH.to_owned(),
        kernel: read_trim(&root.join("proc/sys/kernel/osrelease")),
        ..Overview::default()
    };
    o.firmware = root.join("sys").is_dir().then(|| {
        if root.join("sys/firmware/efi").is_dir() {
            "UEFI".to_owned()
        } else {
            "BIOS".to_owned()
        }
    });
    o.uptime = read_trim(&root.join("proc/uptime"))
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map(|s| s as u64);
    if let Some(cpuinfo) = read_trim(&root.join("proc/cpuinfo")) {
        let (cpu, cores, threads) = parse_cpuinfo(&cpuinfo);
        o.cpu = cpu;
        o.cores = cores;
        o.threads = threads;
    }
    if let Some(meminfo) = read_trim(&root.join("proc/meminfo")) {
        let (total, available) = parse_meminfo(&meminfo);
        o.memory = total;
        o.memory_available = available;
    }
    let dmi = |name: &str| read_trim(&root.join("sys/class/dmi/id").join(name));
    o.system = join_names(dmi("sys_vendor"), dmi("product_name"));
    o.board = join_names(dmi("board_vendor"), dmi("board_name"));
    o.bios = match (real_name(dmi("bios_vendor")), dmi("bios_version")) {
        (None, None) => None,
        (vendor, version) => {
            let mut s = [vendor, version]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            if let Some(date) = dmi("bios_date") {
                s.push_str(&format!(" ({date})"));
            }
            Some(s)
        }
    };
    o.sensors = sensors_at(&root.join("sys/class/hwmon"));
    o
}

/// The processor's model, cores and threads, from `/proc/cpuinfo`.
pub fn parse_cpuinfo(text: &str) -> (Option<String>, Option<u32>, Option<u32>) {
    let mut model = None;
    let mut threads = 0;
    let mut cores = std::collections::BTreeSet::new();
    let mut physical = String::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "processor" => threads += 1,
            "model name" | "Model" if model.is_none() => {
                model = Some(value.split_whitespace().collect::<Vec<_>>().join(" "))
            }
            "physical id" => physical = value.to_owned(),
            "core id" => {
                cores.insert((physical.clone(), value.to_owned()));
            }
            _ => {}
        }
    }
    let threads = (threads > 0).then_some(threads);
    let cores = if cores.is_empty() {
        threads
    } else {
        Some(cores.len() as u32)
    };
    (model, cores, threads)
}

/// The memory and memory available, in bytes, from `/proc/meminfo`.
pub fn parse_meminfo(text: &str) -> (Option<u64>, Option<u64>) {
    let field = |name: &str| {
        text.lines().find_map(|l| {
            let rest = l.strip_prefix(name)?.strip_prefix(':')?;
            let kib: u64 = rest.trim().trim_end_matches("kB").trim().parse().ok()?;
            Some(kib.saturating_mul(1024))
        })
    };
    (field("MemTotal"), field("MemAvailable"))
}

/// The sensors under `dir` (`/sys/class/hwmon`).
pub fn sensors_at(dir: &Path) -> Vec<Sensor> {
    let mut chips: Vec<_> = match std::fs::read_dir(dir) {
        Ok(entries) => entries.flatten().map(|e| e.path()).collect(),
        Err(_) => return Vec::new(),
    };
    chips.sort_by_key(|p| {
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        // hwmon10 after hwmon9
        let n: u32 = name.trim_start_matches("hwmon").parse().unwrap_or(u32::MAX);
        (n, name)
    });
    let mut out = Vec::new();
    for chip_dir in chips {
        let chip = read_trim(&chip_dir.join("name")).unwrap_or_else(|| "sensor".to_owned());
        let mut inputs: Vec<String> = match std::fs::read_dir(&chip_dir) {
            Ok(entries) => entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with("_input"))
                .collect(),
            Err(_) => continue,
        };
        inputs.sort_by_key(|n| {
            let stem = n.trim_end_matches("_input");
            let digits = stem.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            let kind = &stem[..stem.len() - digits.len()];
            (kind.to_owned(), digits.parse::<u32>().unwrap_or(0))
        });
        for input in inputs {
            let stem = input.trim_end_matches("_input");
            let (kind, scale) = if stem.starts_with("temp") {
                ("temperature", 1000.0)
            } else if stem.starts_with("fan") {
                ("fan", 1.0)
            } else if stem.starts_with("in") {
                ("voltage", 1000.0)
            } else {
                continue;
            };
            let Some(raw) = read_trim(&chip_dir.join(&input)).and_then(|s| s.parse::<f64>().ok())
            else {
                continue;
            };
            // A temperature far off is a sensor not wired up.
            let value = raw / scale;
            if kind == "temperature" && !(-40.0..=150.0).contains(&value) {
                continue;
            }
            let label = read_trim(&chip_dir.join(format!("{stem}_label")))
                .unwrap_or_else(|| stem.to_owned());
            out.push(Sensor {
                chip: chip.clone(),
                label,
                kind: kind.to_owned(),
                value,
            });
        }
    }
    out
}

/// Splits `Intel Corporation [8086]` into the name and the bracketed ID.
fn name_and_id(value: &str) -> (String, String) {
    let value = value.trim();
    if let Some(open) = value.rfind(" [")
        && value.ends_with(']')
    {
        let id = &value[open + 2..value.len() - 1];
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return (value[..open].trim().to_owned(), id.to_ascii_lowercase());
        }
    }
    (value.to_owned(), String::new())
}

/// The PCI devices in `lspci -vmmnnk -D`'s answer.
pub fn parse_lspci(text: &str) -> Vec<PciDevice> {
    let mut out = Vec::new();
    for record in text.split("\n\n") {
        let mut d = PciDevice::default();
        let (mut vendor_id, mut device_id) = (String::new(), String::new());
        let (mut svendor, mut sdevice) = (None, None);
        for line in record.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "Slot" => d.slot = value.strip_prefix("0000:").unwrap_or(value).to_owned(),
                "Class" => (d.class, d.class_id) = name_and_id(value),
                "Vendor" => (d.vendor, vendor_id) = name_and_id(value),
                "Device" => (d.device, device_id) = name_and_id(value),
                "SVendor" => svendor = Some(name_and_id(value).0),
                "SDevice" => sdevice = Some(name_and_id(value).0),
                "Rev" => d.revision = Some(value.to_owned()),
                "Driver" => d.driver = Some(value.to_owned()),
                "Module" => d.modules.push(value.to_owned()),
                _ => {}
            }
        }
        if d.slot.is_empty() {
            continue;
        }
        d.id = format!("{vendor_id}:{device_id}");
        d.subsystem = match (svendor, sdevice) {
            (Some(v), Some(s)) if s != d.device || v != d.vendor => {
                Some(if v == d.vendor { s } else { format!("{v} {s}") })
            }
            _ => None,
        };
        out.push(d);
    }
    out
}

/// What a USB class code is.
pub fn usb_class(code: u8) -> Option<&'static str> {
    Some(match code {
        0x01 => "Audio",
        0x02 => "Communications",
        0x03 => "Human interface (keyboard, mouse)",
        0x05 => "Physical interface",
        0x06 => "Imaging",
        0x07 => "Printer",
        0x08 => "Mass storage",
        0x09 => "Hub",
        0x0a => "Communications data",
        0x0b => "Smart card",
        0x0d => "Content security",
        0x0e => "Video",
        0x0f => "Health",
        0x10 => "Audio/video",
        0x11 => "Billboard",
        0x12 => "USB-C bridge",
        0xdc => "Diagnostic",
        0xe0 => "Wireless (Bluetooth)",
        0xef => "Miscellaneous",
        0xfe => "Application specific",
        0xff => "Vendor specific",
        _ => return None,
    })
}

fn hex_u8(s: Option<String>) -> Option<u8> {
    u8::from_str_radix(s?.trim(), 16).ok()
}

/// The USB devices under `dir` (`/sys/bus/usb/devices`). Serial numbers
/// are not read.
pub fn usb_at(dir: &Path) -> Vec<UsbDevice> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let mut out = Vec::new();
    for name in &names {
        // Interfaces are named <port>:<config>.<interface>.
        if name.contains(':') {
            continue;
        }
        let path = dir.join(name);
        let read = |f: &str| read_trim(&path.join(f));
        let (Some(vendor), Some(product)) = (read("idVendor"), read("idProduct")) else {
            continue;
        };
        let mut d = UsbDevice {
            port: name.clone(),
            bus: read("busnum").and_then(|s| s.parse().ok()).unwrap_or(0),
            device: read("devnum").and_then(|s| s.parse().ok()).unwrap_or(0),
            id: format!("{vendor}:{product}"),
            vendor: read("manufacturer"),
            product: read("product"),
            speed: read("speed").and_then(|s| s.parse().ok()),
            version: read("version"),
            serial: read("serial").filter(|s| !s.is_empty()),
            ..UsbDevice::default()
        };
        let mut class = hex_u8(read("bDeviceClass")).filter(|&c| c != 0);
        d.storage = class == Some(MASS_STORAGE);
        let prefix = format!("{name}:");
        let mut interfaces: Vec<&String> =
            names.iter().filter(|n| n.starts_with(&prefix)).collect();
        interfaces.sort();
        for interface in interfaces {
            let ipath = dir.join(interface);
            let kind = hex_u8(read_trim(&ipath.join("bInterfaceClass")));
            d.storage |= kind == Some(MASS_STORAGE);
            if class.is_none() {
                class = kind;
            }
            if let Ok(driver) = std::fs::read_link(ipath.join("driver"))
                && let Some(driver) = driver.file_name()
            {
                let driver = driver.to_string_lossy().into_owned();
                if !d.drivers.contains(&driver) {
                    d.drivers.push(driver);
                }
            }
        }
        d.class = class.and_then(usb_class).map(str::to_owned);
        out.push(d);
    }
    out.sort_by_key(|a| usb_port_key(&a.port));
    out
}

/// The USB class of disks, sticks and card readers.
const MASS_STORAGE: u8 = 0x08;

/// Sorts ports as the tree they form: `usb1`, `1-1`, `1-1.2`, `1-2`,
/// `usb2`.
fn usb_port_key(port: &str) -> (u32, Vec<u32>) {
    if let Some(bus) = port.strip_prefix("usb") {
        return (bus.parse().unwrap_or(0), Vec::new());
    }
    let (bus, path) = port.split_once('-').unwrap_or((port, ""));
    (
        bus.parse().unwrap_or(0),
        path.split('.').map(|p| p.parse().unwrap_or(0)).collect(),
    )
}

/// How deep a USB device sits under its bus's root hub: 0 for the root
/// hub, 1 for a device on one of its ports.
pub fn usb_depth(port: &str) -> usize {
    if port.starts_with("usb") {
        0
    } else {
        port.split('.').count()
    }
}

/// Undoes `/dev/kmsg`'s escapes (`\x0a`, `\\`).
fn unescape_kmsg(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1] == b'x'
            && let Ok(b) = u8::from_str_radix(&s[i + 2..i + 4], 16)
        {
            out.push(b);
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One record read from `/dev/kmsg`: `priority,seq,microseconds,flags;text`
/// then, on lines starting with a space, its device's details (dropped).
pub fn parse_kmsg(record: &str) -> Option<KernelMessage> {
    let (head, text) = record.split_once(';')?;
    let mut fields = head.split(',');
    let priority: u32 = fields.next()?.parse().ok()?;
    let seq: u64 = fields.next()?.parse().ok()?;
    let usec: u64 = fields.next()?.parse().ok()?;
    let text = text.lines().next().unwrap_or("");
    Some(KernelMessage {
        seq,
        level: (priority & 7) as u8,
        time: usec as f64 / 1e6,
        text: unescape_kmsg(text),
    })
}

/// A kernel message as `dmesg` prints it: `[   12.345678] text`, with its
/// level when it is a warning or worse.
pub fn format_message(m: &KernelMessage) -> String {
    if m.level <= 4 {
        format!(
            "[{:>12.6}] {}: {}",
            m.time, LEVELS[m.level as usize], m.text
        )
    } else {
        format!("[{:>12.6}] {}", m.time, m.text)
    }
}

/// A PCI device as one line, as `lspci -nnk` would sum it up.
pub fn format_pci(d: &PciDevice) -> String {
    let mut s = format!(
        "{} {} [{}]: {} {} [{}]",
        d.slot, d.class, d.class_id, d.vendor, d.device, d.id
    );
    if let Some(rev) = &d.revision {
        s.push_str(&format!(" (rev {rev})"));
    }
    match &d.driver {
        Some(driver) => s.push_str(&format!(", driver {driver}")),
        None if !d.modules.is_empty() => s.push_str(&format!(
            ", no driver bound (modules: {})",
            d.modules.join(", ")
        )),
        None => s.push_str(", no driver"),
    }
    s
}

/// A USB device's link speed, in words.
pub fn usb_speed(mbps: f64) -> String {
    match mbps {
        s if s >= 20000.0 => "20 Gbit/s (USB 3.2 2x2)".to_owned(),
        s if s >= 10000.0 => "10 Gbit/s (USB 3.2 Gen 2)".to_owned(),
        s if s >= 5000.0 => "5 Gbit/s (USB 3.2 Gen 1)".to_owned(),
        s if s >= 480.0 => "480 Mbit/s (USB 2)".to_owned(),
        s if s >= 12.0 => "12 Mbit/s (USB 1.1)".to_owned(),
        s => format!("{s} Mbit/s (USB 1)"),
    }
}

/// A USB device as one line, indented under its hub.
pub fn format_usb(d: &UsbDevice) -> String {
    let name = [d.vendor.as_deref(), d.product.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let mut s = format!(
        "{}{} [{}] {}",
        "  ".repeat(usb_depth(&d.port)),
        d.port,
        d.id,
        if name.is_empty() { "(no name)" } else { &name }
    );
    if let Some(class) = &d.class {
        s.push_str(&format!(", {class}"));
    }
    if let Some(speed) = d.speed {
        s.push_str(&format!(", {}", usb_speed(speed)));
    }
    if !d.drivers.is_empty() {
        s.push_str(&format!(", driver {}", d.drivers.join(", ")));
    }
    s
}

/// The PCI devices of the system this runs on, as `lspci` tells them.
pub fn pci_devices() -> Result<Vec<PciDevice>, String> {
    let out = std::process::Command::new("lspci")
        .args(["-vmmnnk", "-D"])
        .output()
        .map_err(|e| format!("cannot run lspci: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!("lspci: {}", why.trim()));
    }
    Ok(parse_lspci(&String::from_utf8_lossy(&out.stdout)))
}

/// Reads the hardware of the system this runs on.
pub fn read() -> Hardware {
    let root = Path::new("/");
    let mut hw = Hardware {
        overview: overview_at(root),
        usb: usb_at(Path::new("/sys/bus/usb/devices")),
        ..Hardware::default()
    };
    match pci_devices() {
        Ok(pci) => hw.pci = pci,
        Err(e) => hw.errors.push(e),
    }
    hw.without_driver = without_driver(&hw.pci, &hw.usb);
    hw
}

/// Reads the kernel's messages since the system started: from `/dev/kmsg`
/// (as root), or else from the journal, which keeps them too (in a
/// sandbox without `/dev/kmsg` or `CAP_SYSLOG`, as the web interface's).
#[cfg(target_os = "linux")]
pub fn kernel_log() -> Result<KernelLog, String> {
    let messages = match kmsg() {
        Ok(messages) => messages,
        Err(kmsg_error) => {
            journal_kernel().map_err(|e| format!("{kmsg_error}; from the journal: {e}"))?
        }
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let uptime = overview_at(Path::new("/")).uptime.unwrap_or(0);
    Ok(KernelLog {
        boot_time: now.saturating_sub(uptime),
        messages,
    })
}

/// The kernel's messages from the journal (this boot's).
#[cfg(target_os = "linux")]
fn journal_kernel() -> Result<Vec<KernelMessage>, String> {
    let out = std::process::Command::new("journalctl")
        .args(["-k", "-b", "-o", "json", "-q", "--no-pager", "-n"])
        .arg(MAX_MESSAGES.to_string())
        .output()
        .map_err(|e| format!("journalctl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "journalctl: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(parse_journal_kernel(&String::from_utf8_lossy(&out.stdout)))
}

/// Parses `journalctl -k -o json`: one JSON object a line, with the
/// message, its priority and its time since the system started (in µs).
pub fn parse_journal_kernel(text: &str) -> Vec<KernelMessage> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        // A message that is not UTF-8 comes as an array of its bytes.
        let text = match &v["MESSAGE"] {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(bytes) => {
                let bytes: Vec<u8> = bytes
                    .iter()
                    .filter_map(|b| b.as_u64())
                    .map(|b| b as u8)
                    .collect();
                String::from_utf8_lossy(&bytes).into_owned()
            }
            _ => continue,
        };
        let number = |key: &str| v[key].as_str().and_then(|s| s.parse::<u64>().ok());
        let micros =
            number("_SOURCE_MONOTONIC_TIMESTAMP").or_else(|| number("__MONOTONIC_TIMESTAMP"));
        out.push(KernelMessage {
            seq: out.len() as u64,
            level: number("PRIORITY").map(|p| p.min(7) as u8).unwrap_or(6),
            time: micros.unwrap_or(0) as f64 / 1e6,
            text: text.trim_end().to_string(),
        });
    }
    out
}

/// The kernel's messages from `/dev/kmsg`.
#[cfg(target_os = "linux")]
fn kmsg() -> Result<Vec<KernelMessage>, String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/kmsg")
        .map_err(|e| format!("cannot read the kernel's messages: /dev/kmsg: {e}"))?;
    let mut messages = std::collections::VecDeque::new();
    // Each read gives one record.
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(m) = parse_kmsg(&String::from_utf8_lossy(&buf[..n])) {
                    if messages.len() == MAX_MESSAGES {
                        messages.pop_front();
                    }
                    messages.push_back(m);
                }
            }
            // Records overwritten while reading: carry on from the next.
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("reading /dev/kmsg: {e}")),
        }
    }
    Ok(messages.into())
}

/// Reads the kernel's messages: Linux only.
#[cfg(not(target_os = "linux"))]
pub fn kernel_log() -> Result<KernelLog, String> {
    Err("the kernel's messages are read on Linux only".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("paritas-hw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn kernel_messages_from_the_journal() {
        let text = concat!(
            r#"{"MESSAGE":"Linux version 6.12.0","PRIORITY":"5","_SOURCE_MONOTONIC_TIMESTAMP":"0","__MONOTONIC_TIMESTAMP":"7000"}"#,
            "\n",
            r#"{"MESSAGE":"sd 2:0:0:0: [sdb] I/O error\n","PRIORITY":"3","_SOURCE_MONOTONIC_TIMESTAMP":"12345678"}"#,
            "\n",
            r#"{"MESSAGE":[104,105,255],"__MONOTONIC_TIMESTAMP":"2000000"}"#,
            "\nnot json\n",
            r#"{"PRIORITY":"4"}"#,
            "\n"
        );
        let m = parse_journal_kernel(text);
        assert_eq!(m.len(), 3);
        assert_eq!((m[0].seq, m[0].level, m[0].time), (0, 5, 0.0));
        assert_eq!(m[0].text, "Linux version 6.12.0");
        assert_eq!((m[1].level, m[1].time), (3, 12.345678));
        assert_eq!(m[1].text, "sd 2:0:0:0: [sdb] I/O error");
        // Not UTF-8: as its bytes; no priority: info; no source time: the journal's.
        assert_eq!((m[2].seq, m[2].level, m[2].time), (2, 6, 2.0));
        assert_eq!(m[2].text, "hi\u{fffd}");
    }

    #[test]
    fn cpu_and_memory() {
        let cpuinfo = "processor\t: 0\nmodel name\t: Intel(R) Celeron(R) CPU  N3450 @ 1.10GHz\nphysical id\t: 0\ncore id\t\t: 0\n\n\
                       processor\t: 1\nmodel name\t: Intel(R) Celeron(R) CPU  N3450 @ 1.10GHz\nphysical id\t: 0\ncore id\t\t: 0\n\n\
                       processor\t: 2\nphysical id\t: 0\ncore id\t\t: 1\n";
        assert_eq!(
            parse_cpuinfo(cpuinfo),
            (
                Some("Intel(R) Celeron(R) CPU N3450 @ 1.10GHz".into()),
                Some(2),
                Some(3)
            )
        );
        // ARM: no core ids, a Model line.
        assert_eq!(
            parse_cpuinfo("processor : 0\nprocessor : 1\nModel : Raspberry Pi 4 Model B Rev 1.4\n"),
            (
                Some("Raspberry Pi 4 Model B Rev 1.4".into()),
                Some(2),
                Some(2)
            )
        );
        assert_eq!(
            parse_meminfo(
                "MemTotal:        8041836 kB\nMemFree:  100 kB\nMemAvailable:    6123456 kB\n"
            ),
            (Some(8041836 * 1024), Some(6123456 * 1024))
        );
        assert_eq!(parse_meminfo("nothing"), (None, None));
    }

    #[test]
    fn overview_from_files() {
        let root = temp("overview");
        write(
            &root.join("proc/sys/kernel/osrelease"),
            "6.12.57+deb13-amd64\n",
        );
        write(&root.join("proc/uptime"), "3725.41 7000.00\n");
        write(
            &root.join("proc/meminfo"),
            "MemTotal: 1024 kB\nMemAvailable: 512 kB\n",
        );
        let dmi = root.join("sys/class/dmi/id");
        write(&dmi.join("sys_vendor"), "IceWhale\n");
        write(&dmi.join("product_name"), "ZimaBoard\n");
        write(&dmi.join("board_vendor"), "To Be Filled By O.E.M.\n");
        write(&dmi.join("board_name"), "Default string\n");
        write(&dmi.join("bios_vendor"), "American Megatrends Inc.\n");
        write(&dmi.join("bios_version"), "5.13\n");
        write(&dmi.join("bios_date"), "08/03/2023\n");
        // Never read: but here to show they are not.
        write(&dmi.join("product_serial"), "SECRET123\n");
        std::fs::create_dir_all(root.join("sys/firmware/efi")).unwrap();
        let hw = root.join("sys/class/hwmon");
        write(&hw.join("hwmon0/name"), "coretemp\n");
        write(&hw.join("hwmon0/temp1_input"), "45000\n");
        write(&hw.join("hwmon0/temp1_label"), "Package id 0\n");
        write(&hw.join("hwmon0/temp2_input"), "-273000\n");
        write(&hw.join("hwmon10/name"), "it8613\n");
        write(&hw.join("hwmon10/fan1_input"), "1200\n");
        write(&hw.join("hwmon10/in0_input"), "1200\n");
        let o = overview_at(&root);
        assert_eq!(o.kernel.as_deref(), Some("6.12.57+deb13-amd64"));
        assert_eq!(o.uptime, Some(3725));
        assert_eq!(o.memory, Some(1024 * 1024));
        assert_eq!(o.firmware.as_deref(), Some("UEFI"));
        assert_eq!(o.system.as_deref(), Some("IceWhale ZimaBoard"));
        assert_eq!(o.board, None, "placeholders are not names");
        assert_eq!(
            o.bios.as_deref(),
            Some("American Megatrends Inc. 5.13 (08/03/2023)")
        );
        assert!(!format!("{o:?}").contains("SECRET123"));
        let readings: Vec<_> = o
            .sensors
            .iter()
            .map(|s| (s.chip.as_str(), s.label.as_str(), s.kind.as_str(), s.value))
            .collect();
        assert_eq!(
            readings,
            [
                ("coretemp", "Package id 0", "temperature", 45.0),
                ("it8613", "fan1", "fan", 1200.0),
                ("it8613", "in0", "voltage", 1.2),
            ],
            "by chip number, an unwired sensor left out"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lspci() {
        let text = "Slot:\t0000:00:00.0\nClass:\tHost bridge [0600]\nVendor:\tIntel Corporation [8086]\nDevice:\tCeleron N3350/Pentium N4200/Atom E3900 Series Host Bridge [5af0]\nSVendor:\tIntel Corporation [8086]\nSDevice:\tCeleron N3350/Pentium N4200/Atom E3900 Series Host Bridge [7270]\nRev:\t0b\n\n\
                    Slot:\t0000:00:12.0\nClass:\tSATA controller [0106]\nVendor:\tIntel Corporation [8086]\nDevice:\tCeleron N3350/Pentium N4200/Atom E3900 Series SATA AHCI Controller [5ae3]\nSVendor:\tDefault string [8086]\nSDevice:\tDefault string [7270]\nRev:\t0b\nProgIf:\t01\nDriver:\tahci\nModule:\tahci\n\n\
                    Slot:\t0001:02:00.0\nClass:\tEthernet controller [0200]\nVendor:\tRealtek Semiconductor Co., Ltd. [10ec]\nDevice:\tRTL8111/8168/8211/8411 PCI Express Gigabit Ethernet Controller [8168]\nModule:\tr8169\n";
        let devices = parse_lspci(text);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].slot, "00:00.0");
        assert_eq!(devices[0].subsystem, None, "the same names");
        assert_eq!(devices[1].class, "SATA controller");
        assert_eq!(devices[1].class_id, "0106");
        assert_eq!(devices[1].id, "8086:5ae3");
        assert_eq!(devices[1].driver.as_deref(), Some("ahci"));
        assert_eq!(
            devices[1].subsystem.as_deref(),
            Some("Default string Default string")
        );
        assert_eq!(
            devices[2].slot, "0001:02:00.0",
            "a domain other than 0 kept"
        );
        assert_eq!(devices[2].id, "10ec:8168");
        assert_eq!(
            format_pci(&devices[1]),
            "00:12.0 SATA controller [0106]: Intel Corporation Celeron N3350/Pentium N4200/Atom E3900 Series SATA AHCI Controller [8086:5ae3] (rev 0b), driver ahci"
        );
        assert!(format_pci(&devices[2]).ends_with("no driver bound (modules: r8169)"));
    }

    #[cfg(unix)]
    #[test]
    fn usb_from_sysfs() {
        let dir = temp("usb");
        let dev = |name: &str, files: &[(&str, &str)]| {
            for (f, v) in files {
                write(&dir.join(name).join(f), v);
            }
        };
        dev(
            "usb2",
            &[
                ("idVendor", "1d6b"),
                ("idProduct", "0003"),
                ("busnum", "2"),
                ("devnum", "1"),
                ("speed", "5000"),
                ("bDeviceClass", "09"),
                ("product", "xHCI Host Controller"),
            ],
        );
        dev(
            "2-1",
            &[
                ("idVendor", "152d"),
                ("idProduct", "0578"),
                ("busnum", "2"),
                ("devnum", "3"),
                ("speed", "5000"),
                ("bDeviceClass", "00"),
                ("manufacturer", "JMicron"),
                ("product", "USB to ATA/ATAPI Bridge"),
                ("serial", "0123456789ABCDEF"),
                ("version", " 3.20"),
            ],
        );
        dev("2-1:1.0", &[("bInterfaceClass", "08")]);
        dev(
            "usb1",
            &[
                ("idVendor", "1d6b"),
                ("idProduct", "0002"),
                ("busnum", "1"),
                ("devnum", "1"),
                ("speed", "480"),
                ("bDeviceClass", "09"),
            ],
        );
        dev(
            "1-1.2",
            &[
                ("idVendor", "0781"),
                ("idProduct", "5583"),
                ("busnum", "1"),
                ("devnum", "4"),
                ("speed", "480"),
            ],
        );
        dev(
            "1-1",
            &[
                ("idVendor", "05e3"),
                ("idProduct", "0610"),
                ("busnum", "1"),
                ("devnum", "2"),
                ("speed", "480"),
                ("bDeviceClass", "09"),
            ],
        );
        let drivers = dir.join("drivers/uas");
        std::fs::create_dir_all(&drivers).unwrap();
        std::os::unix::fs::symlink(&drivers, dir.join("2-1:1.0/driver")).unwrap();
        let usb = usb_at(&dir);
        let ports: Vec<_> = usb.iter().map(|d| d.port.as_str()).collect();
        assert_eq!(
            ports,
            ["usb1", "1-1", "1-1.2", "usb2", "2-1"],
            "as a tree, interfaces left out"
        );
        let bridge = &usb[4];
        assert_eq!(bridge.id, "152d:0578");
        assert_eq!(
            bridge.class.as_deref(),
            Some("Mass storage"),
            "from its interface"
        );
        assert_eq!(bridge.drivers, ["uas"]);
        assert_eq!(bridge.version.as_deref(), Some("3.20"));
        assert_eq!(bridge.serial.as_deref(), Some("0123456789ABCDEF"));
        assert!(
            !serde_json::to_string(&usb)
                .unwrap()
                .contains("0123456789ABCDEF")
                && usb.iter().all(|d| !format_usb(d).contains("01234567")),
            "not shown with the hardware"
        );
        assert_eq!(
            format_usb(bridge),
            "  2-1 [152d:0578] JMicron USB to ATA/ATAPI Bridge, Mass storage, 5 Gbit/s (USB 3.2 Gen 1), driver uas"
        );
        assert_eq!(usb_depth("1-1.2"), 2);
        assert_eq!(usb_depth("usb1"), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn kmsg_records() {
        let m = parse_kmsg("4,1203,5140900,-;sd 2:0:0:0: [sdb] Write cache: disabled\\x0aagain\n SUBSYSTEM=scsi\n DEVICE=+scsi:2:0:0:0\n").unwrap();
        assert_eq!(m.level, 4);
        assert_eq!(m.seq, 1203);
        assert!((m.time - 5.1409).abs() < 1e-9);
        assert_eq!(m.text, "sd 2:0:0:0: [sdb] Write cache: disabled\nagain");
        // Facility 3 (daemon), level 6.
        assert_eq!(
            parse_kmsg("30,5,100,-;systemd[1]: started").unwrap().level,
            6
        );
        assert_eq!(parse_kmsg("garbage"), None);
        assert_eq!(
            format_message(&m),
            "[    5.140900] warning: sd 2:0:0:0: [sdb] Write cache: disabled\nagain"
        );
        let info = KernelMessage {
            seq: 1,
            level: 6,
            time: 0.5,
            text: "hello".into(),
        };
        assert_eq!(format_message(&info), "[    0.500000] hello");
    }

    #[test]
    fn devices_without_a_driver() {
        let pci = |class: &str, driver: Option<&str>| PciDevice {
            class: "A device".into(),
            class_id: class.into(),
            vendor: "Acme".into(),
            device: "X1".into(),
            id: "1234:5678".into(),
            driver: driver.map(Into::into),
            ..PciDevice::default()
        };
        let all = [
            pci("0200", None),
            pci("0106", Some("ahci")),
            pci("0600", None),
            pci("0c05", None),
            pci("0c03", None),
            pci("0200", Some("vfio-pci")),
        ];
        let usb = [
            UsbDevice {
                storage: true,
                id: "a:b".into(),
                ..UsbDevice::default()
            },
            UsbDevice {
                product: Some("USB 10/100/1G/2.5G LAN".into()),
                id: "c:d".into(),
                ..UsbDevice::default()
            },
            UsbDevice {
                product: Some("A keypad".into()),
                ..UsbDevice::default()
            },
        ];
        let found = without_driver(&all, &usb);
        let acme = "Acme X1 (A device, 1234:5678)";
        assert_eq!(
            found,
            [
                acme,
                acme,
                "a USB device (USB, USB a:b)",
                "USB 10/100/1G/2.5G LAN (USB, USB c:d)"
            ]
        );
        // Told of once, and again only for one that is new.
        let file = std::env::temp_dir().join(format!("paritas-undriven-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        assert_eq!(undriven_news(&file, &[]), None);
        let (subject, body) = undriven_news(&file, &found[..1]).unwrap();
        assert_eq!(subject, "A device has no driver");
        assert!(body.contains(acme));
        assert_eq!(undriven_news(&file, &found[..1]), None);
        assert!(undriven_news(&file, &found[1..]).unwrap().1.contains("a:b"));
        assert_eq!(undriven_news(&file, &[]), None, "gone is no news");
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn speeds() {
        assert_eq!(usb_speed(480.0), "480 Mbit/s (USB 2)");
        assert_eq!(usb_speed(10000.0), "10 Gbit/s (USB 3.2 Gen 2)");
        assert_eq!(usb_speed(1.5), "1.5 Mbit/s (USB 1)");
    }
}
