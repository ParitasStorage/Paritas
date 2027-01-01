//! Virtual machines, on the Paritas OS.
//!
//! As with [`crate::docker`], they run only while the array is started: a
//! machine's settings are kept on the stick
//! (`/etc/paritas/vms/<name>.json`), and its disk, with its UEFI
//! variables, on one data disk (`/mnt/disk2/vms/<name>/`). The server
//! starts those set to start with the array once the disks are mounted, and
//! shuts all of them down, as their power button would, before unmounting.
//!
//! Each is a QEMU process in a systemd unit of its own
//! (`paritas-vm-<name>`), with no more of the system than it needs, so it
//! outlives a restart of the server, which finds it again by its unit. It
//! is spoken to over sockets in `/run/paritas/vms`: QEMU's monitor (QMP),
//! its screen (VNC, relayed by the web page), and the guest agent, if the
//! guest runs one.
//!
//! Each of a machine's network cards is on the local network, with an
//! address of its own there (macvtap: the server and the machine cannot
//! reach each other that way), untagged, on a VLAN or as a trunk; or on a
//! private one behind the server (a bridge with DHCP and NAT, from which it
//! reaches the server).

use crate::docker::{Location, Member, Programs};
pub use crate::vm_nics::{NicModel, VmNetwork, VmNic};
use crate::vm_pci::{self, PciPick};
use crate::vm_tools::{self, Guest, GuestTools};
use crate::vm_usb::{UsbChoice, UsbPick};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where the settings are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/vms.json";
/// Where the machines' settings are kept by default.
pub const DEFAULT_MACHINES: &str = "/etc/paritas/vms";
/// The folder of the machines' disks, at the top of their data disk.
pub const FOLDER: &str = "vms";
/// Where the machines' sockets are.
pub const RUN: &str = "/run/paritas/vms";
/// The private network's bridge. The names of all links made here start
/// with `pvm`, which the OS's network settings leave alone.
pub const BRIDGE: &str = "pvm0";
/// The machine type new machines get, kept with them so that an update of
/// QEMU does not change the hardware under a guest.
const MACHINE: &str = "pc-q35-10.0";
const OVMF_CODE: &str = "/usr/share/OVMF/OVMF_CODE_4M.fd";
const OVMF_VARS: &str = "/usr/share/OVMF/OVMF_VARS_4M.fd";
/// The firmware with Secure Boot, and its settings with Microsoft's keys,
/// which Windows and most of Linux are signed for.
const OVMF_CODE_SECURE: &str = "/usr/share/OVMF/OVMF_CODE_4M.secboot.fd";
const OVMF_VARS_SECURE: &str = "/usr/share/OVMF/OVMF_VARS_4M.ms.fd";
/// The program that is a machine's TPM.
const SWTPM: &str = "/usr/bin/swtpm";
/// What a machine's TPM keeps, in its folder: with it goes what the guest
/// locked with it, such as a disk's encryption.
const TPM: &str = "tpm";
/// What is being done to a machine whose disk is not there yet.
const COPYING: &str = "copying its disk";
const DOWNLOADING: &str = "downloading its disk";

/// Memory left to the system, which runs from it, when one is started.
const KEEP_FREE: u64 = 512 << 20;
/// How long a machine has to shut down when asked.
const SHUTDOWN: Duration = Duration::from_secs(180);
/// How long all have when the array stops, or they are turned off, before
/// they are cut off. Shorter than a client waits for an answer (two
/// minutes, in [`crate::control`]).
const ARRAY_STOP: Duration = Duration::from_secs(90);

/// What a guest needs of its hardware.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestOs {
    /// Linux, BSD and others with virtio drivers.
    #[default]
    Linux,
    /// Windows, which has none of its own: a SATA disk and an Intel
    /// network card, the clock in local time, and Hyper-V's hints.
    Windows,
}

/// What the user chooses of a machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmSpec {
    /// Its name.
    pub name: String,
    /// What it runs.
    #[serde(default)]
    pub os: GuestOs,
    /// Processors.
    pub cpus: u32,
    /// Memory, in MiB.
    pub memory_mib: u64,
    /// Its disk's size, in GiB; it takes space as it is filled. 0 for none.
    pub disk_gib: u64,
    /// For a new machine: an image its disk is copied from
    /// (`/mnt/user/isos/haos_ova.qcow2`), or `template:haos` for one that
    /// is downloaded (see [`crate::vm_templates`]). Not kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// An image in its CD drive (`/mnt/user/isos/debian.iso`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iso: Option<String>,
    /// UEFI firmware, rather than a BIOS.
    #[serde(default)]
    pub uefi: bool,
    /// Secure Boot and a TPM 2.0, both of which Windows 11 asks for. With
    /// UEFI only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secure: bool,
    /// Its network cards.
    #[serde(default)]
    pub nics: Vec<VmNic>,
    /// Whether it starts with the array.
    #[serde(default)]
    pub autostart: bool,
    /// The server's USB devices it is given while it runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usb: Vec<UsbPick>,
    /// The server's PCI devices it is given while it runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pci: Vec<PciPick>,
}

/// A machine's settings, as kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmConfig {
    /// What the user chose.
    #[serde(flatten)]
    pub spec: VmSpec,
    /// Its identity.
    pub uuid: String,
    /// Its machine type.
    pub machine: String,
    /// The template it was made from, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

/// The settings of all machines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmSettings {
    /// Whether machines can run, while the array is started.
    #[serde(default)]
    pub enabled: bool,
    /// The data disk their disks are on.
    #[serde(default)]
    pub location: Location,
    /// For [`Location::Auto`]: the disk chosen, kept while it is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<usize>,
    /// The pool their disks are on, by UUID, whatever `location` says (see
    /// [`crate::pools`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
}

/// An address a running machine has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmAddress {
    /// Which of its network cards has it.
    #[serde(default)]
    pub nic: usize,
    /// `lan` or `private`.
    pub network: String,
    /// The address.
    pub address: String,
}

/// A machine as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmInfo {
    /// Its settings.
    #[serde(flatten)]
    pub config: VmConfig,
    /// `running`, `paused` or `stopped`.
    pub state: String,
    /// Its addresses, as far as they are known.
    #[serde(default)]
    pub addresses: Vec<VmAddress>,
    /// While running: the server's interface each of its network cards goes
    /// through, a VLAN's own (`enp2s0.20`) for one on a VLAN; empty for one
    /// on the private network.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub through: Vec<String>,
    /// Where its disk is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_path: Option<String>,
    /// The space its disk takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_used: Option<u64>,
    /// While running: for each of its USB devices, whether it has it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usb_there: Vec<bool>,
    /// What its guest agent says, if one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<Guest>,
    /// Whether the guest tools' disc is in its CD drive.
    #[serde(default)]
    pub tools_disc: bool,
    /// What is being done to it, if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<String>,
    /// Why the last thing done to it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The private network.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateNetwork {
    /// Its bridge.
    pub bridge: String,
    /// Its subnet.
    pub subnet: String,
    /// The server's address on it.
    pub gateway: String,
}

/// The machines as the server sees them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmsInfo {
    /// Why machines cannot run here, if they cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// Whether they can run while the array is started.
    pub enabled: bool,
    /// Whether they can now.
    pub ready: bool,
    /// Where their disks are: `auto` or a data disk, `disk2`.
    pub location: String,
    /// That data disk, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,
    /// Their folder there, while the array is started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Whether the processor runs them (KVM): without it they are emulated,
    /// and very slow.
    pub accelerated: bool,
    /// The system's processors.
    pub cpus: u32,
    /// The system's memory, in MiB, and what of it a new machine can have.
    pub memory_mib: u64,
    /// See `memory_mib`.
    pub memory_free_mib: u64,
    /// The private network, once made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<PrivateNetwork>,
    /// Why they cannot run now, if the array is started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The machines, by name.
    pub machines: Vec<VmInfo>,
    /// The USB devices they can be given.
    #[serde(default)]
    pub usb: Vec<UsbChoice>,
    /// The PCI devices, and which they can be given.
    #[serde(default)]
    pub pci_devices: Vec<vm_pci::Choice>,
    /// Why they can be given none, if so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pci_unavailable: Option<String>,
    /// The guest tools there are for them.
    #[serde(default)]
    pub tools: GuestTools,
    /// What machines can be made from (see [`crate::vm_templates`]).
    #[serde(default)]
    pub templates: Vec<crate::vm_templates::TemplateInfo>,
}

/// What can be done to a machine.
pub const ACTIONS: [&str; 8] = [
    "start",
    "shutdown",
    "force-off",
    "reset",
    "pause",
    "resume",
    INSERT_TOOLS,
    EJECT_TOOLS,
];
/// Puts the guest tools' disc in the CD drive, fetching it first if the
/// server does not have it.
pub const INSERT_TOOLS: &str = "insert-tools";
/// Takes it out, and puts back what the machine's settings say.
pub const EJECT_TOOLS: &str = "eject-tools";

/// Said where machines are not managed.
pub const NOT_MANAGED: &str = "virtual machines are run by Paritas on the Paritas OS only: on \
     another system, use its own";

fn unit(name: &str) -> String {
    format!("paritas-vm-{name}.service")
}

/// A socket of machine `name`: `qmp`, `vnc` or `agent`.
pub fn socket(name: &str, what: &str) -> PathBuf {
    Path::new(RUN).join(format!("{name}.{what}"))
}

/// The link of the machine's network card `n`: `pvmt…` for its tap on the
/// private bridge, `pvml…` for its macvtap on the local network. At most 15
/// characters.
fn link(config: &VmConfig, n: usize) -> String {
    let id: String = config.uuid.chars().filter(|c| *c != '-').take(10).collect();
    let kind = match config.spec.nics[n].network {
        VmNetwork::Lan => 'l',
        VmNetwork::Private => 't',
    };
    format!("pvm{kind}{id}{n}")
}

/// The kinds of disk images that can be copied, by the ends of their names,
/// and what `qemu-img` calls them.
const DISK_IMAGES: &[(&str, &str)] = &[
    (".qcow2", "qcow2"),
    (".vmdk", "vmdk"),
    (".vdi", "vdi"),
    (".vhdx", "vhdx"),
    (".vhd", "vpc"),
    (".img", "raw"),
    (".raw", "raw"),
];

/// Where `qemu-img` sees an image, and the folder it copies it to.
const IMAGE_IN: &str = "/run/image";
const IMAGE_OUT: &str = "/run/to";

/// The unit that copies machine `name`'s disk.
fn copy_unit(name: &str) -> String {
    format!("paritas-vm-copy-{name}.service")
}

/// Whether a file's name is that of a disc or disk image.
fn is_image(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".iso") || DISK_IMAGES.iter().any(|(end, _)| name.ends_with(end))
}

/// Checks the path of an image: on the array or an unassigned disk, never the
/// system's own files or devices.
fn check_path(path: &str, example: &str) -> Result<(), String> {
    let plain = Path::new(path)
        .components()
        .all(|c| !matches!(c, std::path::Component::ParentDir));
    if !(Path::new(path).starts_with("/mnt") && plain) || path.chars().any(char::is_control) {
        return Err(format!(
            "{path:?}: give the image's full path in a share, such as /mnt/user/isos/{example}"
        ));
    }
    Ok(())
}

/// Checks the path of a disk image: what `qemu-img` calls its kind, by its
/// name. What is in it is not asked: a file could say that it is another
/// kind, one that names further files of the server.
fn check_image(image: &str) -> Result<&'static str, String> {
    check_path(image, "haos_ova.qcow2")?;
    if image.contains(['"', '\\']) {
        return Err(format!(
            "{image:?}: rename it first, without quotes and backslashes"
        ));
    }
    let lower = image.to_ascii_lowercase();
    let kind = DISK_IMAGES.iter().find(|(end, _)| lower.ends_with(end));
    kind.map(|(_, kind)| *kind).ok_or_else(|| {
        let ends: Vec<&str> = DISK_IMAGES.iter().map(|(end, _)| *end).collect();
        format!(
            "{image}: not a disk image that can be used ({}); one that is packed (.xz, .zip) has \
             to be unpacked first",
            ends.join(", ")
        )
    })
}

/// What `qemu-img info` says of an image: its size as a disk in bytes; an
/// error if it needs other files, which are not copied, nor to be read.
fn image_size(json: &str) -> Result<u64, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "the image cannot be read".to_string())?;
    let data = &v["format-specific"]["data"];
    let extents = data["extents"].as_array().map_or(1, Vec::len);
    if !v["backing-filename"].is_null()
        || !v["full-backing-filename"].is_null()
        || !data["data-file"].is_null()
        || extents > 1
    {
        return Err("the image is only a part of a disk: it needs other files too".into());
    }
    if v["encrypted"] == true {
        return Err("the image is encrypted".into());
    }
    v["virtual-size"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| "the image is empty".into())
}

impl VmSpec {
    /// Checks what can be checked without the system.
    pub fn check(&mut self) -> Result<(), String> {
        crate::docker::check_name(&self.name)
            .map_err(|e| e.replace("a project name", "a virtual machine's name"))?;
        if !(1..=256).contains(&self.cpus) {
            return Err("give it from 1 to 256 processors".into());
        }
        if !(64..=(16 << 20)).contains(&self.memory_mib) {
            return Err("give it 64 MiB of memory or more".into());
        }
        if self.disk_gib > (64 << 10) {
            return Err("a disk is at most 64 TiB".into());
        }
        if let Some(image) = &self.image {
            match crate::vm_templates::named(image) {
                Some(template) => drop(template?),
                None => drop(check_image(image)?),
            }
        }
        if self.disk_gib == 0 && self.iso.is_none() && self.image.is_none() {
            return Err("give it a disk, an image in its CD drive, or both".into());
        }
        if let Some(iso) = &self.iso {
            check_path(iso, "debian.iso")?;
        }
        if self.secure && !self.uefi {
            return Err("Secure Boot and a TPM need UEFI firmware, not a BIOS".into());
        }
        if self.usb.len() > crate::vm_usb::MOST {
            return Err(format!(
                "give it at most {} USB devices",
                crate::vm_usb::MOST
            ));
        }
        for (n, u) in self.usb.iter().enumerate() {
            u.check()?;
            let same = |o: &UsbPick| (&o.id, &o.serial, &o.port) == (&u.id, &u.serial, &u.port);
            if self.usb[..n].iter().any(same) {
                return Err(format!("{} is given twice", u.name));
            }
        }
        if self.pci.len() > vm_pci::MOST {
            return Err(format!("give it at most {} PCI devices", vm_pci::MOST));
        }
        for (n, p) in self.pci.iter().enumerate() {
            p.check()?;
            if self.pci[..n].iter().any(|o| o.slot == p.slot) {
                return Err(format!("{} is given twice", p.name));
            }
        }
        if self.nics.len() > crate::vm_nics::MOST {
            return Err(format!(
                "give it at most {} network cards",
                crate::vm_nics::MOST
            ));
        }
        for n in 0..self.nics.len() {
            self.nics[n].check()?;
            let mac = &self.nics[n].mac;
            if !mac.is_empty() && self.nics[..n].iter().any(|o| o.mac == *mac) {
                return Err(format!("two network cards have the MAC address {mac}"));
            }
        }
        Ok(())
    }
}

/// The machine's UEFI settings, in its folder: each firmware has its own.
fn uefi_vars(spec: &VmSpec) -> &'static str {
    if spec.secure {
        "uefi-vars-secure.fd"
    } else {
        "uefi-vars.fd"
    }
}

/// Random bytes as hex digits.
fn random_hex(bytes: usize) -> Result<String, String> {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).map_err(|e| format!("no randomness: {e}"))?;
    Ok(b.iter().map(|b| format!("{b:02x}")).collect())
}

fn new_uuid() -> Result<String, String> {
    let h = random_hex(16)?;
    Ok(format!(
        "{}-{}-4{}-a{}-{}",
        &h[..8],
        &h[8..12],
        &h[13..16],
        &h[17..20],
        &h[20..32]
    ))
}

/// An address in the range QEMU's makers have.
fn new_mac() -> Result<String, String> {
    let h = random_hex(3)?;
    Ok(format!("52:54:00:{}:{}:{}", &h[..2], &h[2..4], &h[4..6]))
}

/// A value in a QEMU option, whose commas are doubled.
fn value(v: &str) -> String {
    v.replace(',', ",,")
}

/// QEMU's arguments for a machine whose disk's folder is `dir`. `lan` says
/// it has the local network, on descriptor 3; `tap` is its link on the
/// private one.
/// `usb` are the nodes of its USB devices that are there.
fn qemu_args(
    c: &VmConfig,
    dir: &Path,
    kvm: bool,
    vhost: bool,
    usb: &[Option<String>],
    pci: &[Vec<String>],
) -> Vec<String> {
    let s = &c.spec;
    let windows = s.os == GuestOs::Windows;
    let cpu = match (kvm, windows) {
        (false, _) => "max",
        (true, false) => "host",
        (true, true) => "host,hv_relaxed,hv_spinlocks=0x1fff,hv_vapic,hv_time",
    };
    let rtc = if windows {
        "base=localtime,driftfix=slew"
    } else {
        "base=utc"
    };
    let at = |what: &str| value(&socket(&s.name, what).display().to_string());
    let file = |name: &str| value(&dir.join(name).display().to_string());
    let mut args: Vec<String> = Vec::new();
    let mut add = |flag: &str, v: String| args.extend([flag.to_string(), v]);
    add("-name", format!("guest={}", s.name));
    add("-uuid", c.uuid.clone());
    // Without the clock that systems have not needed since they know KVM's (or
    // Windows Hyper-V's): it woke QEMU a thousand times a second.
    add(
        "-machine",
        format!(
            "{},accel={},hpet=off{}",
            c.machine,
            if kvm { "kvm" } else { "tcg" },
            // For firmware whose settings only it may write.
            if s.secure { ",smm=on" } else { "" }
        ),
    );
    add("-cpu", cpu.into());
    add("-smp", format!("{0},sockets=1,cores={0},threads=1", s.cpus));
    add("-m", format!("{}M", s.memory_mib));
    add("-rtc", rtc.into());
    add(
        "-sandbox",
        "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny".into(),
    );
    add("-display", "none".into());
    add("-device", "VGA,vgamem_mb=32".into());
    add("-device", "qemu-xhci".into());
    // The pointer where the browser's is, rather than moved by steps.
    add("-device", "usb-tablet".into());
    for (n, node) in usb.iter().enumerate() {
        if let Some(node) = node {
            add(
                "-device",
                format!(
                    "usb-host,id={},hostdevice={node}",
                    crate::vm_usb::qemu_id(n)
                ),
            );
        }
    }
    add("-device", "virtio-rng-pci".into());
    add("-vnc", format!("unix:{}", at("vnc")));
    add("-qmp", format!("unix:{},server=on,wait=off", at("qmp")));
    add("-device", "virtio-serial-pci".into());
    add(
        "-chardev",
        format!("socket,id=agent,path={},server=on,wait=off", at("agent")),
    );
    add(
        "-device",
        "virtserialport,chardev=agent,name=org.qemu.guest_agent.0".into(),
    );
    if s.uefi {
        let code = if s.secure {
            add(
                "-global",
                "driver=cfi.pflash01,property=secure,value=on".into(),
            );
            add("-global", "ICH9-LPC.disable_s3=1".into());
            OVMF_CODE_SECURE
        } else {
            OVMF_CODE
        };
        add(
            "-drive",
            format!("if=pflash,unit=0,format=raw,readonly=on,file={code}"),
        );
        add(
            "-drive",
            format!("if=pflash,unit=1,format=raw,file={}", file(uefi_vars(s))),
        );
    }
    if s.secure {
        add("-chardev", format!("socket,id=tpm,path={}", at("tpm")));
        add("-tpmdev", "emulator,id=tpm0,chardev=tpm".into());
        add("-device", "tpm-crb,tpmdev=tpm0".into());
    }
    if s.disk_gib > 0 {
        add(
            "-drive",
            format!(
                "if=none,id=disk0,format=qcow2,cache=none,discard=unmap,detect-zeroes=unmap,file={}",
                file("disk.qcow2")
            ),
        );
        // The disk first: while nothing is installed on it, the CD starts.
        let device = if windows {
            "ide-hd,bus=ide.0"
        } else {
            "virtio-blk-pci"
        };
        add("-device", format!("{device},drive=disk0,bootindex=1"));
    }
    // The drive is there without a disc too.
    let disc = s.iso.as_ref().map_or(String::new(), |iso| {
        format!(",format=raw,readonly=on,file={}", value(iso))
    });
    add("-drive", format!("if=none,id=cd0,media=cdrom{disc}"));
    add("-device", "ide-cd,bus=ide.1,drive=cd0,bootindex=2".into());
    // Those on the local network come open, from descriptor 3 on.
    let mut open = 3;
    for (n, nic) in s.nics.iter().enumerate() {
        let model = nic.model.unwrap_or(if windows {
            NicModel::Intel
        } else {
            NicModel::Virtio
        });
        let (card, vhost) = match model {
            NicModel::Virtio => ("virtio-net-pci", if vhost { ",vhost=on" } else { "" }),
            NicModel::Intel => ("e1000e", ""),
        };
        let end = match nic.network {
            VmNetwork::Lan => {
                open += 1;
                format!("fd={}", open - 1)
            }
            VmNetwork::Private => {
                format!("ifname={},script=no,downscript=no", link(c, n))
            }
        };
        add("-netdev", format!("tap,id=net{n},{end}{vhost}"));
        add("-device", format!("{card},netdev=net{n},mac={}", nic.mac));
    }
    args.extend(vm_pci::qemu_args(pci));
    args.insert(0, "-no-user-config".into());
    args.insert(0, "-nodefaults".into());
    args
}

/// Whether two IPv4 subnets (`10.0.0.0/8`) overlap; no if either is not one.
fn overlap(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Option<(u32, u32)> {
        let (ip, bits) = s.split_once('/').unwrap_or((s, "32"));
        let ip: std::net::Ipv4Addr = ip.parse().ok()?;
        Some((ip.into(), bits.parse().ok().filter(|b| *b <= 32)?))
    };
    match (parse(a), parse(b)) {
        (Some((x, m)), Some((y, n))) => {
            let bits = m.min(n);
            bits == 0 || (x ^ y) >> (32 - bits) == 0
        }
        _ => false,
    }
}

/// The first of a few private subnets that no route of the system's is in
/// (`ip -j route show`): its first three numbers.
fn free_subnet(routes: &str) -> Option<&'static str> {
    let routes: Vec<Value> = serde_json::from_str(routes).unwrap_or_default();
    ["192.168.122", "192.168.222", "10.77.77", "172.29.77"]
        .into_iter()
        .find(|base| {
            !routes
                .iter()
                .filter(|r| r["dev"] != BRIDGE)
                .filter_map(|r| r["dst"].as_str())
                .any(|dst| dst != "default" && overlap(dst, &format!("{base}.0/24")))
        })
}

/// The address the private network's DHCP server gave `mac`, in
/// `networkctl --json=short status`: the last of them.
fn leased(status: &str, mac: &str) -> Option<String> {
    let status: Value = serde_json::from_str(status).ok()?;
    let mac: Vec<u64> = mac
        .split(':')
        .filter_map(|b| u64::from_str_radix(b, 16).ok())
        .collect();
    let bytes = |v: &Value| -> Vec<u64> {
        v.as_array()
            .map(|a| a.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default()
    };
    status["DHCPServer"]["Leases"]
        .as_array()?
        .iter()
        .rev()
        .filter(|l| {
            // By its card, or by a client ID that is one (type 1).
            bytes(&l["HardwareAddress"]).starts_with(&mac)
                || bytes(&l["ClientId"]).strip_prefix(&[1]) == Some(&mac)
        })
        .find_map(|l| match bytes(&l["Address"])[..] {
            [a, b, c, d] => Some(format!("{a}.{b}.{c}.{d}")),
            _ => None,
        })
}

/// The IPv4 address `mac` has among neighbours (`ip -j neigh show`).
fn neighbour(neigh: &str, mac: &str) -> Option<String> {
    let list: Vec<Value> = serde_json::from_str(neigh).ok()?;
    list.iter()
        .filter(|n| {
            n["lladdr"]
                .as_str()
                .is_some_and(|m| m.eq_ignore_ascii_case(mac))
        })
        .filter_map(|n| n["dst"].as_str())
        .find(|a| !a.contains(':'))
        .map(str::to_string)
}

/// Each network card's first usable address, by MAC, in the guest agent's
/// answer.
fn agent_addresses(answer: &Value) -> Vec<(String, String)> {
    answer
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let mac = i["hardware-address"].as_str()?.to_ascii_lowercase();
            let all: Vec<&str> = i["ip-addresses"]
                .as_array()?
                .iter()
                .filter_map(|a| a["ip-address"].as_str())
                .filter(|a| !a.starts_with("fe80:") && *a != "::1" && !a.starts_with("127."))
                .collect();
            let best = all.iter().find(|a| !a.contains(':')).or(all.first())?;
            Some((mac, best.to_string()))
        })
        .collect()
}

/// Sends `command` to a QEMU monitor (`greets`) or guest agent on `stream`,
/// and gives back what it returns.
#[cfg(unix)]
pub(crate) fn ask(
    path: &Path,
    command: &str,
    greets: bool,
    wait: Duration,
) -> Result<Value, String> {
    use std::io::{BufRead, BufReader, Write};
    let fail = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            "it did not answer".to_string()
        }
        _ => e.to_string(),
    };
    let stream = std::os::unix::net::UnixStream::connect(path).map_err(fail)?;
    stream.set_read_timeout(Some(wait)).map_err(fail)?;
    stream.set_write_timeout(Some(wait)).map_err(fail)?;
    let mut lines = BufReader::new(&stream);
    let mut next = || -> Result<Value, String> {
        let until = Instant::now() + wait;
        loop {
            let mut line = String::new();
            if lines.read_line(&mut line).map_err(fail)? == 0 {
                return Err("it hung up".into());
            }
            let v: Value = serde_json::from_str(line.trim()).unwrap_or_default();
            if let Some(e) = v["error"]["desc"].as_str() {
                return Err(e.to_string());
            }
            if v.get("return").is_some() || v.get("QMP").is_some() {
                return Ok(v);
            }
            // Otherwise an event.
            if Instant::now() > until {
                return Err("it did not answer".into());
            }
        }
    };
    let send = |text: &str| {
        (&stream)
            .write_all(format!("{text}\n").as_bytes())
            .map_err(fail)
    };
    if greets {
        next()?;
        send(r#"{"execute":"qmp_capabilities"}"#)?;
        next()?;
    }
    // One with arguments is given whole.
    if command.starts_with('{') {
        send(command)?;
    } else {
        send(&serde_json::json!({ "execute": command }).to_string())?;
    }
    next().map(|v| v["return"].clone())
}

/// Where machines run, while they can.
#[derive(Clone, Debug)]
struct Ready {
    /// Their folder: `/mnt/disk2/vms`.
    folder: PathBuf,
    /// The data disk, if it is on one.
    slot: Option<usize>,
}

/// What a guest agent said: its machine's addresses, by network card, and
/// what it is.
type Said = (Vec<(String, String)>, Option<Guest>);

#[derive(Default)]
struct State {
    /// The USB devices running machines have: by machine, the node each
    /// was given by.
    usb: BTreeMap<String, Vec<Option<String>>>,
    mount_root: Option<PathBuf>,
    ready: Option<Ready>,
    error: Option<String>,
    busy: BTreeMap<String, String>,
    failed: BTreeMap<String, String>,
    private: Option<PrivateNetwork>,
    /// The interfaces each running machine's network cards go through.
    through: BTreeMap<String, Vec<String>>,
    /// What the guest agents said, and when they were asked: addresses, and
    /// what one is, if one answered.
    asked: BTreeMap<String, (Instant, Said)>,
    /// The PCI devices of machines that are starting, by machine.
    pci_starting: BTreeMap<String, Vec<String>>,
    /// The PCI devices' names, and when they were read.
    pci_names: Option<(Instant, Vec<crate::hardware::PciDevice>)>,
    /// How much of the guest tools' disc has come, in percent, while it is
    /// being fetched.
    fetching: Option<u8>,
}

type Tell = Box<dyn Fn(&str, &str) + Send>;

/// The machines, for the server.
pub struct Vms {
    /// Where the settings are; `None` where machines are not managed.
    config: Option<PathBuf>,
    machines: PathBuf,
    programs: Box<dyn Programs>,
    tell: Mutex<Option<Tell>>,
    state: Mutex<State>,
    /// Set while the array is being stopped: what is starting gives up.
    /// systemd starts nothing ordered after the server while that is being
    /// stopped, so waiting for it would hold the stop up for ever.
    cancelled: std::sync::atomic::AtomicBool,
    /// Held for reading while a machine is being started: a stop waits for
    /// those before it looks at which run.
    starts: std::sync::RwLock<()>,
}

impl Default for Vms {
    /// Not managed: every change is refused.
    fn default() -> Vms {
        Vms::new(None, PathBuf::from(DEFAULT_MACHINES))
    }
}

impl std::fmt::Debug for Vms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vms")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Answers a request about machines, or gives it back.
pub fn answer(
    vms: &Arc<Vms>,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::Vms => Response::Vms(Box::new(vms.info())),
        Request::SetVms { enabled, location } => done(vms.set(enabled, location.as_deref())),
        Request::SaveVm { spec, new } => done(vms.save(spec, new)),
        Request::RemoveVm { name, disk } => done(vms.remove(&name, disk)),
        Request::VmAction { name, action } => done(vms.act(&name, &action)),
        Request::VmImages => Response::VmImages(vms.images()),
        #[cfg(target_os = "linux")]
        Request::OpenVmScreen { name } => match vms.open_screen(&name) {
            Ok(fd) => Response::Opened(crate::control::Opened {
                name,
                bytes: 0,
                file: crate::control::PassedFile(Some(Arc::new(fd))),
            }),
            Err(e) => Response::Error(e),
        },
        #[cfg(not(target_os = "linux"))]
        Request::OpenVmScreen { .. } => Response::Error(NOT_MANAGED.into()),
        other => return Err(Box::new(other)),
    })
}

impl Vms {
    /// Machines with their settings in `config` (`None`: not managed here)
    /// and `machines`, run by the system's programs.
    pub fn new(config: Option<PathBuf>, machines: PathBuf) -> Vms {
        Vms::with_programs(config, machines, crate::docker::system_programs())
    }

    /// The same, run by `programs`.
    pub fn with_programs(
        config: Option<PathBuf>,
        machines: PathBuf,
        programs: Box<dyn Programs>,
    ) -> Vms {
        Vms {
            config,
            machines,
            programs,
            tell: Mutex::new(None),
            state: Mutex::default(),
            cancelled: Default::default(),
            starts: Default::default(),
        }
    }

    /// Sets what is told of failures in the background.
    pub fn set_tell(&self, tell: impl Fn(&str, &str) + Send + 'static) {
        *self.tell.lock().unwrap() = Some(Box::new(tell));
    }

    fn tell(&self, subject: &str, body: &str) {
        eprintln!("paritasd: {subject}: {body}");
        if let Some(tell) = &*self.tell.lock().unwrap() {
            tell(subject, body);
        }
    }

    fn settings(&self) -> VmSettings {
        self.config
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default()
    }

    fn save_settings(&self, settings: &VmSettings) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        let text = serde_json::to_vec_pretty(settings).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.machines.join(format!("{name}.json"))
    }

    fn load(&self, name: &str) -> Result<VmConfig, String> {
        crate::docker::check_name(name)?;
        crate::record::load::<Value>(&self.file(name))
            .and_then(|v| serde_json::from_value::<VmConfig>(crate::vm_nics::upgraded(v)).ok())
            .filter(|c| c.spec.name == name)
            .ok_or_else(|| format!("there is no virtual machine {name}"))
    }

    /// The machines' settings, by name.
    fn all(&self) -> Vec<VmConfig> {
        let mut found: Vec<VmConfig> = std::fs::read_dir(&self.machines)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                self.load(name.strip_suffix(".json")?).ok()
            })
            .collect();
        found.sort_by(|a, b| a.spec.name.cmp(&b.spec.name));
        found
    }

    fn ready(&self) -> Result<Ready, String> {
        let s = self.state.lock().unwrap();
        s.ready.clone().ok_or_else(|| {
            if !self.settings().enabled {
                "virtual machines are off: turn them on first (VMs › VM Settings, or paritas vm \
                 enable)"
                    .into()
            } else if s.mount_root.is_none() {
                "virtual machines run while the array is started: start it first".into()
            } else {
                s.error.clone().unwrap_or("they are not ready yet".into())
            }
        })
    }

    fn active(&self, name: &str) -> bool {
        self.programs
            .run("systemctl", &["is-active", "--quiet", &unit(name)])
            .is_ok()
    }

    fn kvm(&self) -> bool {
        self.programs.host(Path::new("/dev/kvm")).exists()
    }

    /// The USB devices there are.
    fn usb_devices(&self) -> Vec<crate::hardware::UsbDevice> {
        crate::hardware::usb_at(&self.programs.host(Path::new("/sys/bus/usb/devices")))
    }

    /// The nodes of a machine's devices that are there, and that no other
    /// running machine has.
    fn usb_nodes(&self, name: &str, spec: &VmSpec) -> Vec<Option<String>> {
        if spec.usb.is_empty() {
            return Vec::new();
        }
        let devices = self.usb_devices();
        let taken: Vec<String> = {
            let s = self.state.lock().unwrap();
            let others = s.usb.iter().filter(|(n, _)| *n != name);
            others.flat_map(|(_, n)| n).flatten().cloned().collect()
        };
        let mut out: Vec<Option<String>> = Vec::new();
        for pick in &spec.usb {
            let node = pick.find(&devices).map(crate::vm_usb::node);
            let free = |n: &String| !taken.contains(n) && !out.contains(&Some(n.clone()));
            out.push(node.filter(free));
        }
        out
    }

    /// The PCI devices as they are.
    fn pci_parts(&self) -> Vec<vm_pci::Part> {
        vm_pci::parts_at(&self.programs.host(Path::new("/sys")))
    }

    /// The server's interfaces.
    fn interfaces(&self) -> Vec<crate::system::Interface> {
        let args = ["-d", "-j", "address", "show"];
        crate::system::interfaces_in(&self.programs.run("ip", &args).unwrap_or_default())
    }

    /// The PCI devices, and which a machine can be given; or why none.
    fn pci_choices(&self) -> (Vec<vm_pci::Choice>, Option<String>) {
        const AGAIN: Duration = Duration::from_secs(60);
        let parts = self.pci_parts();
        if parts.iter().all(|p| p.group.is_none()) {
            return (Vec::new(), Some(vm_pci::NO_IOMMU.into()));
        }
        let known = {
            let s = self.state.lock().unwrap();
            let fresh = s.pci_names.as_ref().filter(|(at, _)| at.elapsed() < AGAIN);
            fresh.map(|(_, names)| names.clone())
        };
        let names = known.unwrap_or_else(|| {
            let text = self.programs.run("lspci", &["-vmmnnk", "-D"]);
            let names = crate::hardware::parse_lspci(&text.unwrap_or_default());
            self.state.lock().unwrap().pci_names = Some((Instant::now(), names.clone()));
            names
        });
        (vm_pci::choices(&parts, &names, &self.interfaces()), None)
    }

    /// The PCI devices machines that run, or are starting, have: by machine.
    fn pci_held(&self, parts: &[vm_pci::Part]) -> Vec<(String, Vec<String>)> {
        // Those starting first: one that runs by now is among the others.
        let starting = self.state.lock().unwrap().pci_starting.clone();
        let running = self
            .all()
            .into_iter()
            .filter(|c| !c.spec.pci.is_empty() && self.active(&c.spec.name))
            .map(|c| {
                let groups = c.spec.pci.iter().map(|p| vm_pci::group_of(parts, &p.slot));
                let slots = groups.flatten().map(|p| p.slot.clone()).collect();
                (c.spec.name, slots)
            });
        starting.into_iter().chain(running).collect()
    }

    /// Writes to one of the kernel's files, which are not replaced as
    /// others are.
    fn tell_kernel(&self, path: &str, text: &str) -> Result<(), String> {
        const SCRIPT: &str = r#"printf '%s\n' "$2" > "$1""#;
        self.programs
            .run("sh", &["-c", SCRIPT, "sh", path, text])
            .map(drop)
    }

    /// Has `driver` run the PCI device `slot`, or, if `None`, what the
    /// kernel would choose.
    fn drive(&self, slot: &str, driver: Option<&str>) -> Result<(), String> {
        let dir = format!("/sys/bus/pci/devices/{slot}");
        self.tell_kernel(&format!("{dir}/driver_override"), driver.unwrap_or(""))?;
        let bound = Path::new(&dir).join("driver");
        if self.programs.host(&bound).symlink_metadata().is_ok() {
            self.tell_kernel(&format!("{dir}/driver/unbind"), slot)?;
        }
        self.tell_kernel("/sys/bus/pci/drivers_probe", slot)
    }

    /// Takes the PCI devices of `spec` from the server for machine `name`:
    /// their addresses, by group, and the groups' numbers. Nothing is taken
    /// unless all can be.
    fn take_pci(&self, name: &str, spec: &VmSpec) -> Result<(Vec<Vec<String>>, Vec<u32>), String> {
        if spec.pci.is_empty() {
            return Ok(Default::default());
        }
        let parts = self.pci_parts();
        let interfaces = self.interfaces();
        let held = self.pci_held(&parts);
        let (mut slots, mut groups) = (Vec::new(), Vec::new());
        for pick in &spec.pci {
            let taken = pick.take(&parts, &interfaces)?;
            let has = |s: &Vec<String>| taken.iter().any(|p| s.contains(&p.slot));
            if let Some((other, _)) = held.iter().find(|(n, s)| n != name && has(s)) {
                return Err(format!("{other}, which is running, has {}", pick.name));
            }
            let group = taken.iter().find_map(|p| p.group).ok_or(vm_pci::NO_IOMMU)?;
            // Two of one group: it is taken once.
            if !groups.contains(&group) {
                groups.push(group);
                slots.push(taken.iter().map(|p| p.slot.clone()).collect::<Vec<_>>());
            }
        }
        // Said first, or `return_pci` would give them back.
        self.state
            .lock()
            .unwrap()
            .pci_starting
            .insert(name.into(), slots.concat());
        self.programs
            .run("modprobe", &[vm_pci::DRIVER])
            .map_err(|e| format!("the driver that gives PCI devices away: {e}"))?;
        for slot in slots.iter().flatten() {
            let has = |parts: &[vm_pci::Part]| {
                let p = parts.iter().find(|p| p.slot == *slot);
                p.is_some_and(|p| p.driver.as_deref() == Some(vm_pci::DRIVER))
            };
            if !has(&parts) {
                self.drive(slot, Some(vm_pci::DRIVER))
                    .map_err(|e| format!("the server did not let go of {slot}: {e}"))?;
                if !has(&self.pci_parts()) {
                    return Err(format!("the server did not let go of {slot}"));
                }
            }
        }
        Ok((slots, groups))
    }

    /// Gives the server back the PCI devices of machines that are off.
    pub fn return_pci(&self) {
        let ours = Path::new("/sys/bus/pci/drivers").join(vm_pci::DRIVER);
        let there: Vec<String> = std::fs::read_dir(self.programs.host(&ours))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| vm_pci::full_slot(&e.file_name().to_string_lossy()))
            .collect();
        if there.is_empty() || self.config.is_none() {
            return;
        }
        let held = self.pci_held(&self.pci_parts());
        for slot in there {
            if held.iter().any(|(_, s)| s.contains(&slot)) {
                continue;
            }
            match self.drive(&slot, None) {
                Ok(()) => eprintln!("paritasd: the server has PCI device {slot} back"),
                Err(e) => eprintln!("paritasd: PCI device {slot} is not back: {e}"),
            }
        }
    }

    /// Hands running machines their USB devices that were plugged in since,
    /// and takes back those pulled out. Called every few seconds.
    pub fn watch_usb(&self) {
        for config in self.all() {
            let name = config.spec.name.clone();
            let busy = self.state.lock().unwrap().busy.contains_key(&name);
            if config.spec.usb.is_empty() || busy {
                continue;
            }
            if !self.active(&name) {
                self.state.lock().unwrap().usb.remove(&name);
                continue;
            }
            let known = self.state.lock().unwrap().usb.get(&name).cloned();
            let mut has = match known {
                Some(has) => has,
                // The server was restarted while it ran: it says itself.
                None => (0..config.spec.usb.len())
                    .map(|n| self.usb_in(&name, n))
                    .collect(),
            };
            has.resize(config.spec.usb.len(), None);
            let want = self.usb_nodes(&name, &config.spec);
            for (n, (has, want)) in has.iter_mut().zip(want).enumerate() {
                if *has == want {
                    continue;
                }
                let what = &config.spec.usb[n].name;
                match self.change_usb(&name, n, has.is_some(), want.as_deref()) {
                    Ok(()) => {
                        let how = if want.is_some() { "has" } else { "lost" };
                        eprintln!("paritasd: {name} {how} its USB device {what}");
                        *has = want;
                    }
                    // Tried again the next time.
                    Err(e) => {
                        eprintln!("paritasd: {name}: USB device {what}: {e}");
                        *has = None;
                    }
                }
            }
            self.state.lock().unwrap().usb.insert(name, has);
        }
    }

    /// The node of a running machine's `n`th device, if it has it.
    fn usb_in(&self, name: &str, n: usize) -> Option<String> {
        let path = format!("/machine/peripheral/{}", crate::vm_usb::qemu_id(n));
        let ask = serde_json::json!({
            "execute": "qom-get",
            "arguments": { "path": path, "property": "hostdevice" },
        });
        let answer = self.monitor(name, &ask.to_string()).ok()?;
        answer
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// Takes a running machine's `n`th device away, if it `had` it, and
    /// gives it the one at `node`.
    fn change_usb(
        &self,
        name: &str,
        n: usize,
        had: bool,
        node: Option<&str>,
    ) -> Result<(), String> {
        let id = crate::vm_usb::qemu_id(n);
        if had {
            let ask = serde_json::json!({ "execute": "device_del", "arguments": { "id": id } });
            self.monitor(name, &ask.to_string())?;
        }
        let Some(node) = node else {
            return Ok(());
        };
        // Its sandbox lets it open that one too.
        self.programs.run(
            "systemctl",
            &[
                "set-property",
                "--runtime",
                &unit(name),
                &format!("DeviceAllow={node} rw"),
            ],
        )?;
        let ask = serde_json::json!({
            "execute": "device_add",
            "arguments": { "driver": "usb-host", "id": id, "hostdevice": node },
        });
        self.monitor(name, &ask.to_string()).map(drop)
    }

    fn monitor(&self, name: &str, command: &str) -> Result<Value, String> {
        self.programs
            .ask(&socket(name, "qmp"), command, true, Duration::from_secs(5))
    }

    /// The system's memory: all of it, and free, in bytes.
    fn memory(&self) -> (u64, u64) {
        let text = std::fs::read_to_string(self.programs.host(Path::new("/proc/meminfo")))
            .unwrap_or_default();
        let kib = |key: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
                .unwrap_or(0)
        };
        (kib("MemTotal:") << 10, kib("MemAvailable:") << 10)
    }

    /// The machines.
    pub fn info(&self) -> VmsInfo {
        let settings = self.settings();
        let (ready, error, busy, failed, private, through, given, fetching) = {
            let s = self.state.lock().unwrap();
            (
                s.ready.clone(),
                s.error.clone(),
                s.busy.clone(),
                s.failed.clone(),
                s.private.clone(),
                s.through.clone(),
                s.usb.clone(),
                s.fetching,
            )
        };
        let (pci_devices, pci_unavailable) = if self.config.is_some() {
            self.pci_choices()
        } else {
            Default::default()
        };
        let (total, free) = self.memory();
        let on_bridge = |program: &str, args: &[&str]| {
            private
                .as_ref()
                .and_then(|_| self.programs.run(program, args).ok())
                .unwrap_or_default()
        };
        let leases = on_bridge("networkctl", &["--json=short", "status", BRIDGE]);
        let neigh = on_bridge("ip", &["-j", "neigh", "show", "dev", BRIDGE]);
        let machines = self
            .all()
            .into_iter()
            .map(|config| {
                let name = config.spec.name.clone();
                let running = ready.is_some() && self.active(&name);
                let (addresses, guest) = if running {
                    self.addresses(&config, &leases, &neigh)
                } else {
                    Default::default()
                };
                let windows = config.spec.os == GuestOs::Windows;
                let state = match running.then(|| self.monitor(&name, "query-status")) {
                    None => "stopped",
                    Some(Ok(v)) if v["status"] == "paused" => "paused",
                    Some(_) => "running",
                };
                let disk = ready
                    .as_ref()
                    .filter(|_| config.spec.disk_gib > 0)
                    .map(|r| r.folder.join(&name).join("disk.qcow2"));
                VmInfo {
                    state: state.into(),
                    addresses,
                    guest,
                    tools_disc: running
                        && windows
                        && self
                            .monitor(&name, "query-block")
                            .is_ok_and(|b| vm_tools::disc_in(&b)),
                    through: through
                        .get(&name)
                        .filter(|_| running)
                        .cloned()
                        .unwrap_or_default(),
                    disk_used: disk.as_ref().and_then(|d| used(&self.programs.host(d))),
                    disk_path: disk.map(|d| d.display().to_string()),
                    usb_there: (0..config.spec.usb.len())
                        .filter(|_| running)
                        .map(|n| {
                            let has = given.get(&name).and_then(|g| g.get(n));
                            has.is_some_and(Option::is_some)
                        })
                        .collect(),
                    busy: busy.get(&name).cloned(),
                    error: failed.get(&name).cloned(),
                    config,
                }
            })
            .collect();
        VmsInfo {
            templates: crate::vm_templates::all(),
            unavailable: self.config.is_none().then(|| NOT_MANAGED.to_string()),
            enabled: settings.enabled,
            ready: ready.is_some(),
            location: match (&settings.pool, self.pool_name(&settings)) {
                (None, _) => settings.location.value(),
                (Some(uuid), name) => {
                    format!("{}{}", crate::pools::WORD, name.as_ref().unwrap_or(uuid))
                }
            },
            disk: match &settings.pool {
                Some(_) => self.pool_name(&settings).map(|n| format!("the pool {n}")),
                None => ready
                    .as_ref()
                    .and_then(|r| r.slot)
                    .or(match settings.location {
                        Location::Disk(slot) => Some(slot),
                        _ => settings.chosen,
                    })
                    .map(|s| crate::names::member_name(Member::Data(s))),
            },
            folder: ready.as_ref().map(|r| r.folder.display().to_string()),
            accelerated: self.kvm(),
            cpus: cpus(),
            memory_mib: total >> 20,
            memory_free_mib: free.saturating_sub(KEEP_FREE) >> 20,
            private,
            error,
            machines,
            pci_devices,
            pci_unavailable,
            tools: GuestTools {
                version: vm_tools::VERSION.into(),
                bytes: vm_tools::BYTES,
                have: ready.is_some_and(|r| self.has_tools(&r)),
                fetching,
                commands: vm_tools::commands(),
            },
            usb: if self.config.is_some() {
                crate::vm_usb::choices(&self.usb_devices())
            } else {
                Vec::new()
            },
        }
    }

    /// A running machine's addresses, and what its guest agent, asked now
    /// and then, says it is; those on the private network are also known
    /// from whom the server has heard of.
    fn addresses(
        &self,
        config: &VmConfig,
        leases: &str,
        neigh: &str,
    ) -> (Vec<VmAddress>, Option<Guest>) {
        const AGAIN: Duration = Duration::from_secs(30);
        let name = &config.spec.name;
        let known = {
            let s = self.state.lock().unwrap();
            s.asked
                .get(name)
                .filter(|(at, _)| at.elapsed() < AGAIN)
                .map(|(_, said)| said.clone())
        };
        let (from_agent, guest) = known.unwrap_or_else(|| {
            let ask = |command: &str| {
                let wait = Duration::from_millis(400);
                let socket = socket(name, "agent");
                self.programs.ask(&socket, command, false, wait)
            };
            // Without an agent the first is all that is waited for.
            let got: Said = match ask("guest-info") {
                Ok(info) => (
                    ask("guest-network-get-interfaces")
                        .map(|v| agent_addresses(&v))
                        .unwrap_or_default(),
                    vm_tools::guest(&info, ask("guest-get-osinfo").ok().as_ref()),
                ),
                Err(_) => Default::default(),
            };
            let mut s = self.state.lock().unwrap();
            s.asked.insert(name.clone(), (Instant::now(), got.clone()));
            got
        });
        let find = |mac: &str| {
            from_agent
                .iter()
                .find(|(m, _)| m == mac)
                .map(|(_, a)| a.clone())
        };
        let addresses = config.spec.nics.iter().enumerate().filter_map(|(n, nic)| {
            let address = find(&nic.mac).or_else(|| match nic.network {
                VmNetwork::Lan => None,
                VmNetwork::Private => {
                    leased(leases, &nic.mac).or_else(|| neighbour(neigh, &nic.mac))
                }
            })?;
            Some(VmAddress {
                nic: n,
                network: nic.network.name().into(),
                address,
            })
        });
        (addresses.collect(), guest)
    }

    /// The guest tools' disc.
    fn tools_file(ready: &Ready) -> PathBuf {
        ready
            .folder
            .join(vm_tools::FOLDER)
            .join(vm_tools::file_name())
    }

    fn has_tools(&self, ready: &Ready) -> bool {
        // It gets its name once it is whole and what it should be.
        self.programs.host(&Vms::tools_file(ready)).is_file()
    }

    /// Puts the guest tools' disc in a running machine's CD drive, fetching
    /// it in the background if it is not there.
    fn insert_tools(self: &Arc<Self>, config: &VmConfig) -> Result<String, String> {
        let name = &config.spec.name;
        if config.spec.os != GuestOs::Windows {
            return Err(
                "the disc is for Windows: other systems have the guest agent among their own \
                 packages (qemu-guest-agent)"
                    .into(),
            );
        }
        let ready = self.ready()?;
        let file = Vms::tools_file(&ready);
        if self.has_tools(&ready) {
            self.change_disc(name, Some(&file))?;
            return Ok(format!(
                "the guest tools' disc is in {name}'s CD drive: run virtio-win-guest-tools there"
            ));
        }
        {
            let mut s = self.state.lock().unwrap();
            if let Some(percent) = s.fetching {
                return Err(format!(
                    "the guest tools are being downloaded already ({percent}%)"
                ));
            }
            s.fetching = Some(0);
            s.failed.remove(name);
        }
        let (me, name) = (Arc::clone(self), name.clone());
        let answer = format!(
            "the guest tools are being downloaded ({} MiB), and then go in {name}'s CD drive",
            vm_tools::BYTES >> 20
        );
        std::thread::spawn(move || {
            let result = me
                .fetch_tools(&file)
                .and_then(|()| me.change_disc(&name, Some(&file)));
            let mut s = me.state.lock().unwrap();
            s.fetching = None;
            if let Err(e) = result {
                s.failed.insert(name, format!("the guest tools: {e}"));
            }
        });
        Ok(answer)
    }

    fn fetch_tools(&self, file: &Path) -> Result<(), String> {
        const SPARE: u64 = 1 << 30;
        let dir = file.parent().expect("in a folder");
        let host = self.programs.host(dir);
        let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
        // Older versions, and what was cut short.
        let _ = std::fs::remove_dir_all(&host);
        std::fs::create_dir_all(&host).map_err(fail)?;
        if self
            .programs
            .free(dir)
            .is_some_and(|f| f < vm_tools::BYTES + SPARE)
        {
            return Err("there is not enough room for them on the machines' data disk".into());
        }
        let part = file.with_extension("part");
        let result = self
            .programs
            .download(vm_tools::URL, &part, vm_tools::BYTES, &|done, _| {
                // The disk is about to be unmounted, or the machines go.
                let mut s = self.state.lock().unwrap();
                s.fetching = Some((done * 100 / vm_tools::BYTES).min(100) as u8);
                s.ready.is_some() && !self.cancelled()
            })
            .and_then(|()| match self.programs.sha256(&part)? {
                h if h == vm_tools::SHA256 => {
                    std::fs::rename(self.programs.host(&part), self.programs.host(file))
                        .map_err(fail)
                }
                _ => Err("what came is not the disc expected: it was not used".into()),
            });
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&host);
        }
        result
    }

    /// Changes the disc in a running machine's CD drive, or takes it out.
    fn change_disc(&self, name: &str, file: Option<&Path>) -> Result<(), String> {
        let command = match file {
            Some(f) => serde_json::json!({
                "execute": "blockdev-change-medium",
                "arguments": {
                    "device": "cd0",
                    "filename": f.display().to_string(),
                    "format": "raw",
                    "read-only-mode": "read-only",
                },
            }),
            None => serde_json::json!({"execute": "eject", "arguments": {"device": "cd0"}}),
        }
        .to_string();
        // A system using the disc has the drive locked. It is asked to let
        // go of it, which Windows does at once.
        let mut tries = 0;
        loop {
            match self.monitor(name, &command) {
                Ok(_) => return Ok(()),
                Err(e) if e.contains("locked") => {
                    tries += 1;
                    if tries > 5 {
                        return Err(format!(
                            "{name} is using the disc in its CD drive: eject it there, and try \
                             again"
                        ));
                    }
                    std::thread::sleep(self.programs.patience(Duration::from_secs(1)));
                }
                Err(e) => return Err(format!("{name}: {e}")),
            }
        }
    }

    /// Changes the settings: on or off, and the data disk used (`auto` or
    /// `disk2`). Applied at once if the array is started.
    pub fn set(
        self: &Arc<Self>,
        enabled: Option<bool>,
        location: Option<&str>,
    ) -> Result<String, String> {
        let file = self.config.as_ref().ok_or(NOT_MANAGED)?;
        let mut settings = self.settings();
        if let Some(words) = location {
            let pool = crate::pools::named(words, file).transpose()?;
            let pool = pool.map(|p| p.uuid);
            let new = match pool {
                Some(_) => settings.location,
                None => Location::parse(words)
                    .ok()
                    .filter(|l| !matches!(l, Location::Stick | Location::Cache))
                    .ok_or_else(|| {
                        format!(
                            "{words:?}: the machines' disks go on auto, a data disk such as disk2 \
                             or a pool such as pool:Fast"
                        )
                    })?,
            };
            if (new, &pool) != (settings.location, &settings.pool) {
                if self.all().iter().any(|c| c.spec.disk_gib > 0) {
                    return Err(
                        "there are virtual machines with disks where they are now: remove them \
                         first, keeping their disks if they are to be moved by hand"
                            .into(),
                    );
                }
                settings.chosen = None;
            }
            (settings.location, settings.pool) = (new, pool);
        }
        if let Some(on) = enabled {
            settings.enabled = on;
        }
        let started = self.state.lock().unwrap().mount_root.is_some();
        if started && !settings.enabled {
            self.stop_all()?;
        }
        self.save_settings(&settings)?;
        if !settings.enabled {
            return Ok("virtual machines are off".into());
        }
        if !started {
            return Ok("virtual machines are on: they start with the array".into());
        }
        self.state.lock().unwrap().ready = None;
        self.make_ready()?;
        Ok(if self.kvm() {
            "virtual machines are on".into()
        } else {
            "virtual machines are on, but emulated, which is very slow: turn on virtualization \
             (VT-x, AMD-V or SVM) in the server's BIOS"
                .into()
        })
    }

    /// The array's disks are mounted under `mount_root`: machines can be made,
    /// changed and started. Those that start by themselves do so in
    /// [`array_started`](Self::array_started).
    pub fn disks_mounted(&self, mount_root: &Path) {
        if self.cancelled() {
            return;
        }
        self.state.lock().unwrap().mount_root = Some(mount_root.to_path_buf());
        if self.config.is_some() && self.settings().enabled {
            // Why not is kept, and told by `array_started`.
            let _ = self.make_ready();
        }
    }

    /// The array is started, its disks mounted under `mount_root`: starts
    /// the machines set to.
    pub fn array_started(self: &Arc<Self>, mount_root: &Path) {
        self.disks_mounted(mount_root);
        if self.cancelled() {
            return;
        }
        if self.config.is_none() || !self.settings().enabled {
            return;
        }
        if let Err(e) = self.ready() {
            self.tell("Virtual machines cannot run", &e);
            return;
        }
        for c in self.all().into_iter().filter(|c| c.spec.autostart) {
            let name = &c.spec.name;
            if self.active(name) {
                continue;
            }
            if self.cancelled() {
                return;
            }
            if let Err(e) = self.start(name) {
                if self.cancelled() {
                    return;
                }
                self.state
                    .lock()
                    .unwrap()
                    .failed
                    .insert(name.clone(), e.clone());
                self.tell(&format!("Virtual machine {name} did not start"), &e);
            }
        }
    }

    /// Has what is starting, or would start next, give up: the array is
    /// about to stop.
    pub fn cancel_start(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The array is started: starting is wanted again.
    pub fn allow_start(&self) {
        self.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The array is stopping: shuts the machines down, whose disks are on
    /// it. Those not down in time are cut off, which is told.
    pub fn array_stopping(&self) -> Result<(), String> {
        self.end_copies();
        self.stop_all()?;
        {
            let mut s = self.state.lock().unwrap();
            s.mount_root = None;
            s.ready = None;
        }
        // A download, which stops now, has a file open on the data disk.
        let asked = Instant::now();
        while self.state.lock().unwrap().fetching.is_some()
            && asked.elapsed() < Duration::from_secs(35)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    fn stop_all(&self) -> Result<(), String> {
        if self.state.lock().unwrap().ready.is_none() {
            return Ok(());
        }
        // One whose start began before would run unseen.
        drop(self.starts.write().unwrap());
        let mut up: Vec<String> = self
            .all()
            .into_iter()
            .map(|c| c.spec.name)
            .filter(|n| self.active(n))
            .collect();
        for name in &up {
            let _ = self.power_off(name);
        }
        let asked = Instant::now();
        while !up.is_empty() && asked.elapsed() < self.programs.patience(ARRAY_STOP) {
            std::thread::sleep(self.programs.patience(Duration::from_secs(1)));
            up.retain(|n| self.active(n));
        }
        for name in up {
            self.cut_off(&name)?;
            self.tell(
                &format!("Virtual machine {name} was cut off"),
                &format!(
                    "It did not shut down within {} seconds of being asked to, as the array or \
                     virtual machines were being stopped. Its system may need to shut down when its power button is pressed.",
                    ARRAY_STOP.as_secs()
                ),
            );
        }
        Ok(())
    }

    /// The UUID of the pool that the machines' disks are on.
    pub fn pool(&self) -> Option<String> {
        self.config.as_ref()?;
        self.settings().pool
    }

    fn pool_name(&self, settings: &VmSettings) -> Option<String> {
        let (uuid, file) = (settings.pool.as_ref()?, self.config.as_ref()?);
        let its = crate::pools::kept(uuid, file, Path::new("/"));
        its.ok().map(|(name, _)| name)
    }

    /// The machines' folder on the pool with this UUID. It is a share there,
    /// as on a disk: a volume of its own.
    fn ready_on_pool(&self, root: &Path, uuid: &str) -> Result<Ready, String> {
        let file = self.config.as_ref().ok_or(NOT_MANAGED)?;
        let (name, point) = crate::pools::kept(uuid, file, root)?;
        if !self.programs.mounted(&point) {
            return Err(format!(
                "the pool {name}, which holds the virtual machines' disks, is not in use"
            ));
        }
        let folder = point.join(FOLDER);
        let here = self.programs.host(&folder);
        if !here.is_dir() {
            let at = folder.to_string_lossy();
            self.programs.run("btrfs", &["subvolume", "create", &at])?;
            std::fs::create_dir_all(here).map_err(|e| format!("{at}: {e}"))?;
        }
        Ok(Ready { folder, slot: None })
    }

    /// Chooses the data disk and makes the machines' folder on it.
    fn make_ready(&self) -> Result<(), String> {
        let result = (|| {
            let root = self
                .state
                .lock()
                .unwrap()
                .mount_root
                .clone()
                .ok_or("the array is stopped")?;
            let mut settings = self.settings();
            if let Some(uuid) = &settings.pool {
                return self.ready_on_pool(&root, uuid);
            }
            let slot = match settings.location {
                Location::Disk(slot) => slot,
                _ => {
                    // Once chosen it stays, though the disk is not there:
                    // the machines' disks are on it.
                    let slot = match settings.chosen {
                        Some(slot) => slot,
                        None => crate::docker::emptiest_disk(&*self.programs, &root)?,
                    };
                    if settings.chosen != Some(slot) {
                        settings.chosen = Some(slot);
                        self.save_settings(&settings)?;
                    }
                    slot
                }
            };
            let point = crate::fs::mount_point(&root, slot);
            if !self.programs.mounted(&point) {
                return Err(format!(
                    "{}, which holds the virtual machines' disks, is not mounted (no filesystem, \
                     or missing)",
                    crate::names::member_name(Member::Data(slot))
                ));
            }
            let folder = point.join(FOLDER);
            std::fs::create_dir_all(self.programs.host(&folder))
                .map_err(|e| format!("{}: {e}", folder.display()))?;
            Ok(Ready {
                folder,
                slot: Some(slot),
            })
        })();
        let mut s = self.state.lock().unwrap();
        match result {
            Ok(r) => {
                s.ready = Some(r);
                s.error = None;
                Ok(())
            }
            Err(e) => {
                s.ready = None;
                s.error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// Makes a machine (`new`) or changes one that is stopped.
    pub fn save(self: &Arc<Self>, mut spec: VmSpec, new: bool) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        spec.check()?;
        let name = spec.name.clone();
        let old = match (self.load(&name), new) {
            (Ok(_), true) => return Err(format!("there is a virtual machine {name} already")),
            (Err(e), false) => return Err(e),
            (old, _) => old.ok(),
        };
        let ready = self.ready()?;
        if spec.cpus > cpus() {
            return Err(format!("the server has {} processors", cpus()));
        }
        let (total, _) = self.memory();
        if (spec.memory_mib << 20) + KEEP_FREE > total {
            return Err(format!(
                "the server has {} MiB of memory, and needs {} MiB for itself",
                total >> 20,
                KEEP_FREE >> 20
            ));
        }
        if let Some(iso) = &spec.iso {
            if !self.programs.host(Path::new(iso)).is_file() {
                return Err(format!("{iso}: there is no such image"));
            }
        }
        let mut image = spec.image.take();
        let mut copied = None;
        let mut template = None;
        if let Some(t) = image.as_deref().and_then(crate::vm_templates::named) {
            let t = t?;
            if !new {
                return Err("a machine is made from a template only when it is new".into());
            }
            if spec.memory_mib < t.least_mib {
                return Err(format!("{} needs {} MiB of memory", t.title, t.least_mib));
            }
            spec.disk_gib = spec.disk_gib.max(t.disk_gib);
            spec.uefi = true;
            spec.secure = false;
            image = None;
            template = Some(t);
        }
        if let Some(image) = image {
            if !new {
                return Err("a machine gets its disk from an image only when it is made".into());
            }
            let kind = check_image(&image)?;
            if !self.programs.host(Path::new(&image)).is_file() {
                return Err(format!("{image}: there is no such image"));
            }
            let info = ["info", "--output=json", "-f", kind, IMAGE_IN];
            let info = self
                .image_tool(&name, &image, None, &info)
                .map_err(|e| format!("{image}: it cannot be read as {kind}: {e}"))?;
            let bytes = image_size(&info).map_err(|e| format!("{image}: {e}"))?;
            spec.disk_gib = spec.disk_gib.max(bytes.div_ceil(1 << 30));
            copied = Some((image, kind));
        }
        self.give_macs(&mut spec, old.as_ref().map(|o| &o.spec))?;
        let config = match old {
            Some(old) => {
                if self.active(&name) || self.state.lock().unwrap().busy.contains_key(&name) {
                    return Err(format!("{name} is running: shut it down to change it"));
                }
                if spec.disk_gib < old.spec.disk_gib {
                    return Err("a disk can be made larger, not smaller".into());
                }
                VmConfig { spec, ..old }
            }
            None => VmConfig {
                spec,
                uuid: new_uuid()?,
                machine: MACHINE.into(),
                template: template.map(|t| t.id.to_string()),
            },
        };
        let dir = ready.folder.join(&name);
        let host_dir = self.programs.host(&dir);
        if new && host_dir.exists() {
            return Err(format!(
                "{} is there already, from a machine removed with its disk kept: move or delete \
                 it first, or use another name",
                dir.display()
            ));
        }
        std::fs::create_dir_all(&host_dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if let Err(e) = self.make_files(&config, &dir, copied.is_none() && template.is_none()) {
            if new {
                let _ = std::fs::remove_dir_all(&host_dir);
            }
            return Err(e);
        }
        let file = self.file(&name);
        crate::record::save(
            &file,
            &serde_json::to_vec_pretty(&config).expect("serialises"),
        )
        .map_err(|e| format!("{}: {e}", file.display()))?;
        self.state.lock().unwrap().failed.remove(&name);
        if let Some(t) = template {
            self.fetch_disk(&config, t, dir)?;
            return Ok(format!(
                "{name} is made: {} is being downloaded for it",
                t.title
            ));
        }
        if let Some((image, kind)) = copied {
            let gib = config.spec.disk_gib;
            self.copy_disk(&name, image.clone(), kind, dir, gib)?;
            return Ok(format!(
                "{name} is made: its disk is being copied from {image}"
            ));
        }
        Ok(format!(
            "{name} {}",
            if new { "is made" } else { "is saved" }
        ))
    }

    /// Runs `qemu-img` where it sees the image, as [`IMAGE_IN`], and the
    /// folder `to`, as [`IMAGE_OUT`], but no more of the server's files: an
    /// image can come from anywhere.
    fn image_tool(
        &self,
        name: &str,
        image: &str,
        to: Option<&Path>,
        args: &[&str],
    ) -> Result<String, String> {
        let mut all: Vec<String> = ["--pipe", "--wait", "--collect", "--quiet"]
            .map(String::from)
            .to_vec();
        all.push(format!("--unit={}", copy_unit(name)));
        let mut set = |p: &str| all.push(format!("--property={p}"));
        for p in [
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "ProtectHome=yes",
            "PrivateTmp=yes",
            "PrivateDevices=yes",
            "PrivateNetwork=yes",
            "ProtectKernelTunables=yes",
            "ProtectKernelModules=yes",
            "ProtectControlGroups=yes",
            "RestrictSUIDSGID=yes",
            "RestrictNamespaces=yes",
            "CapabilityBoundingSet=CAP_DAC_OVERRIDE",
            "InaccessiblePaths=-/etc/paritas -/etc/shadow -/etc/ssh -/boot -/var/lib/paritas \
             -/var/lib/samba -/root",
            "TemporaryFileSystem=/mnt /run",
            "Nice=10",
            "IOSchedulingClass=idle",
        ] {
            set(p);
        }
        set(&format!("BindReadOnlyPaths=\"{image}\":{IMAGE_IN}"));
        if let Some(to) = to {
            set(&format!("BindPaths=\"{}\":{IMAGE_OUT}", to.display()));
        }
        all.push("--".into());
        all.push("/usr/bin/qemu-img".into());
        all.extend(args.iter().map(|a| a.to_string()));
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        self.programs.run("systemd-run", &all)
    }

    /// Copies the image to the machine's disk, of `gib`, in the background.
    fn copy_disk(
        self: &Arc<Self>,
        name: &str,
        image: String,
        kind: &'static str,
        dir: PathBuf,
        gib: u64,
    ) -> Result<(), String> {
        self.state
            .lock()
            .unwrap()
            .busy
            .insert(name.into(), COPYING.into());
        let (me, name) = (Arc::clone(self), name.to_string());
        let work = move || {
            let done = me.convert(&name, &image, kind, &dir, gib);
            let mut s = me.state.lock().unwrap();
            s.busy.remove(&name);
            if let Err(e) = done {
                let why = format!(
                    "its disk was not copied from {image}: {e}. Remove the machine, and make it anew"
                );
                s.failed.insert(name.clone(), why.clone());
                drop(s);
                me.tell(&format!("Virtual machine {name} has no disk"), &why);
            }
        };
        std::thread::Builder::new()
            .name("paritas-vm-copy".into())
            .spawn(work)
            .map(drop)
            .map_err(|e| format!("cannot copy its disk: {e}"))
    }

    /// Makes a machine's disk, of `gib`, of the image.
    fn convert(
        &self,
        name: &str,
        image: &str,
        kind: &str,
        dir: &Path,
        gib: u64,
    ) -> Result<(), String> {
        let part = dir.join("disk.new");
        let to = format!("{IMAGE_OUT}/disk.new");
        let args = ["convert", "-q", "-f", kind, "-O", "qcow2", IMAGE_IN, &to];
        let path = part.display().to_string();
        let size = format!("{gib}G");
        let resize = ["resize", "-q", "-f", "qcow2", &path, &size];
        let done = self
            .image_tool(name, image, Some(dir), &args)
            .and_then(|_| self.programs.run("qemu-img", &resize))
            .and_then(|_| {
                let disk = dir.join("disk.qcow2");
                std::fs::rename(self.programs.host(&part), self.programs.host(&disk))
                    .map_err(|e| format!("{}: {e}", disk.display()))
            });
        if done.is_err() {
            let _ = std::fs::remove_file(self.programs.host(&part));
        }
        done
    }

    /// Downloads a template's image to the machine's disk, in the background,
    /// and starts the machine if it starts with the array.
    fn fetch_disk(
        self: &Arc<Self>,
        config: &VmConfig,
        template: &'static crate::vm_templates::Template,
        dir: PathBuf,
    ) -> Result<(), String> {
        let (name, gib) = (config.spec.name.clone(), config.spec.disk_gib);
        let start = config.spec.autostart;
        let doing = |what: &str| format!("{DOWNLOADING} ({what})");
        let first = doing("looking for the newest");
        let mut s = self.state.lock().unwrap();
        s.busy.insert(name.clone(), first);
        drop(s);
        let me = Arc::clone(self);
        let work = move || {
            let (list, packed, image) = (
                dir.join("releases.json"),
                dir.join("image.zip"),
                dir.join("image.vmdk"),
            );
            // Told by the hundredth, and stopped when the disk is needed no
            // more.
            let step = |words: &'static str| {
                let (me, name) = (&me, &name);
                move |done: u64, of: u64| {
                    let mut s = me.state.lock().unwrap();
                    let percent = (done * 100).checked_div(of).unwrap_or(0).min(100);
                    let words = format!("{DOWNLOADING} ({words}{percent}%)");
                    s.busy.insert(name.clone(), words);
                    s.ready.is_some() && !me.cancelled()
                }
            };
            let run = || -> Result<(), String> {
                let programs = &me.programs;
                programs.download(
                    &template.releases(),
                    &list,
                    crate::vm_templates::MAX_LIST,
                    &|_, _| !me.cancelled(),
                )?;
                let text = std::fs::read_to_string(programs.host(&list))
                    .map_err(|e| format!("the list of releases: {e}"))?;
                let found = template.newest(&text)?;
                // The image packed, unpacked, and the disk made of it.
                let needed = found.bytes * 7;
                if programs.free(&dir).is_some_and(|f| f < needed) {
                    return Err(format!(
                        "there is not enough room for it on the machines' data disk: {} GiB are \
                         needed",
                        needed.div_ceil(1 << 30)
                    ));
                }
                programs.download(&found.url, &packed, found.bytes, &step(""))?;
                if programs.sha256(&packed)? != found.sha256 {
                    return Err(
                        "what came is not the image its maker names: it was not used".into(),
                    );
                }
                crate::vm_templates::unpack(
                    &programs.host(&packed),
                    &programs.host(&image),
                    &step("unpacking, "),
                )?;
                let _ = std::fs::remove_file(programs.host(&packed));
                let from = image.display().to_string();
                let info = ["info", "--output=json", "-f", "vmdk", IMAGE_IN];
                let bytes = image_size(&me.image_tool(&name, &from, None, &info)?)?;
                let mut s = me.state.lock().unwrap();
                s.busy.insert(name.clone(), COPYING.into());
                drop(s);
                me.convert(&name, &from, "vmdk", &dir, gib.max(bytes.div_ceil(1 << 30)))
            };
            let done = run();
            for f in [&list, &packed, &image] {
                let _ = std::fs::remove_file(me.programs.host(f));
            }
            me.state.lock().unwrap().busy.remove(&name);
            let title = template.title;
            match done {
                Ok(()) if start => {
                    if let Err(e) = me.start(&name) {
                        let mut s = me.state.lock().unwrap();
                        s.failed
                            .insert(name, format!("it was made, but not started: {e}"));
                    }
                }
                Ok(()) => {}
                Err(e) => {
                    let why = format!(
                        "{title} did not get on its disk: {e}. Remove the machine, and make it anew"
                    );
                    let mut s = me.state.lock().unwrap();
                    s.failed.insert(name.clone(), why.clone());
                    drop(s);
                    me.tell(&format!("Virtual machine {name} has no disk"), &why);
                }
            }
        };
        std::thread::Builder::new()
            .name("paritas-vm-fetch".into())
            .spawn(work)
            .map(drop)
            .map_err(|e| format!("cannot download it: {e}"))
    }

    /// Ends the copying of disks, which holds the data disk, and waits for it.
    fn end_copies(&self) {
        let copying = || -> Vec<String> {
            let s = self.state.lock().unwrap();
            let copying = s
                .busy
                .iter()
                .filter(|(_, what)| *what == COPYING || what.starts_with(DOWNLOADING));
            copying.map(|(name, _)| name.clone()).collect()
        };
        for name in copying() {
            let _ = self.programs.run("systemctl", &["stop", &copy_unit(&name)]);
        }
        let asked = Instant::now();
        while !copying().is_empty() && asked.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Gives each network card without a MAC address one: that of the card
    /// in its place before, on the same network, or a new one. None is
    /// another machine's.
    fn give_macs(&self, spec: &mut VmSpec, old: Option<&VmSpec>) -> Result<(), String> {
        let others: Vec<(String, String)> = self
            .all()
            .into_iter()
            .filter(|c| c.spec.name != spec.name)
            .flat_map(|c| {
                let name = c.spec.name;
                let macs = c.spec.nics.into_iter().map(|n| n.mac);
                macs.map(|m| (m, name.clone())).collect::<Vec<_>>()
            })
            .collect();
        for n in 0..spec.nics.len() {
            let nic = &spec.nics[n];
            if nic.mac.is_empty() {
                let before = old
                    .and_then(|o| o.nics.get(n))
                    .filter(|o| o.network == nic.network)
                    .map(|o| o.mac.clone())
                    .filter(|m| !spec.nics.iter().any(|o| o.mac == *m));
                spec.nics[n].mac = match before {
                    Some(mac) => mac,
                    None => new_mac()?,
                };
            } else if let Some((_, name)) = others.iter().find(|(m, _)| *m == nic.mac) {
                return Err(format!(
                    "{name} has a network card with the MAC address {} already",
                    nic.mac
                ));
            }
        }
        Ok(())
    }

    /// Makes the machine's disk and UEFI variables, or its disk larger.
    fn make_files(&self, config: &VmConfig, dir: &Path, disk: bool) -> Result<(), String> {
        if disk && config.spec.disk_gib > 0 {
            let disk = dir.join("disk.qcow2");
            let path = disk.display().to_string();
            let size = format!("{}G", config.spec.disk_gib);
            if self.programs.host(&disk).is_file() {
                self.programs
                    .run("qemu-img", &["resize", "-q", "-f", "qcow2", &path, &size])
            } else {
                self.programs
                    .run("qemu-img", &["create", "-q", "-f", "qcow2", &path, &size])
            }
            .map_err(|e| format!("its disk was not made: {e}"))?;
        }
        let spec = &config.spec;
        let vars = dir.join(uefi_vars(spec));
        if spec.uefi && !self.programs.host(&vars).is_file() {
            let from = if spec.secure {
                OVMF_VARS_SECURE
            } else {
                OVMF_VARS
            };
            self.programs
                .run("cp", &[from, &vars.display().to_string()])
                .map_err(|e| format!("its UEFI settings were not made: {e}"))?;
        }
        if spec.secure {
            let tpm = dir.join(TPM).display().to_string();
            self.programs
                .run("mkdir", &["-p", "-m", "0700", &tpm])
                .map_err(|e| format!("its TPM was not made: {e}"))?;
        }
        Ok(())
    }

    /// Removes a machine that is stopped, and its disk if `disk`.
    pub fn remove(&self, name: &str, disk: bool) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        self.load(name)?;
        if self.active(name) || self.state.lock().unwrap().busy.contains_key(name) {
            return Err(format!("{name} is running: shut it down first"));
        }
        let mut kept = String::new();
        if disk {
            let dir = self.ready()?.folder.join(name);
            match std::fs::remove_dir_all(self.programs.host(&dir)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", dir.display()));
                }
                _ => {}
            }
        } else {
            kept = format!("; its disk is kept, in {FOLDER}/{name}");
        }
        let file = self.file(name);
        std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let _ = std::fs::remove_file(file.with_extension("json.tmp"));
        let mut s = self.state.lock().unwrap();
        s.failed.remove(name);
        s.asked.remove(name);
        Ok(format!("{name} is removed{kept}"))
    }

    /// Does `action` ([`ACTIONS`]) to a machine. Shutting down goes on in
    /// the background.
    pub fn act(self: &Arc<Self>, name: &str, action: &str) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let config = self.load(name)?;
        if !ACTIONS.contains(&action) {
            return Err(format!("{action}: not one of {}", ACTIONS.join(", ")));
        }
        self.ready()?;
        if action == "start" {
            if let Some(busy) = self.state.lock().unwrap().busy.get(name) {
                return Err(format!("{name} is {busy}: wait until that is done"));
            }
            if self.active(name) {
                return Err(format!("{name} is running"));
            }
            let result = self.start(name);
            let mut s = self.state.lock().unwrap();
            match &result {
                Ok(_) => s.failed.remove(name),
                Err(e) => s.failed.insert(name.into(), e.clone()),
            };
            return result;
        }
        if !self.active(name) {
            return Err(format!("{name} is not running"));
        }
        let monitor = |command: &str| {
            self.monitor(name, command)
                .map_err(|e| format!("{name}: {e}"))
        };
        match action {
            "force-off" => {
                self.cut_off(name)?;
                Ok(format!("{name} is off"))
            }
            "reset" => {
                monitor("system_reset")?;
                // That it would not shut down no longer matters.
                self.state.lock().unwrap().failed.remove(name);
                Ok(format!("{name} is starting again"))
            }
            "pause" => monitor("stop").map(|_| format!("{name} is paused")),
            "resume" => monitor("cont").map(|_| format!("{name} goes on")),
            INSERT_TOOLS => self.insert_tools(&config),
            EJECT_TOOLS => {
                let own = config.spec.iso.as_deref().map(Path::new);
                self.change_disc(name, own)?;
                Ok(format!("the guest tools' disc is out of {name}'s CD drive"))
            }
            _ => {
                {
                    let mut s = self.state.lock().unwrap();
                    if s.busy.contains_key(name) {
                        return Err(format!("{name} is shutting down already"));
                    }
                    s.busy.insert(name.into(), "shutting down".into());
                    s.failed.remove(name);
                }
                if let Err(e) = self.power_off(name) {
                    self.state.lock().unwrap().busy.remove(name);
                    return Err(e);
                }
                let (me, name) = (Arc::clone(self), name.to_string());
                let answer = format!("{name} is shutting down");
                std::thread::spawn(move || {
                    let asked = Instant::now();
                    let limit = me.programs.patience(SHUTDOWN);
                    while me.active(&name) && asked.elapsed() < limit {
                        std::thread::sleep(me.programs.patience(Duration::from_secs(1)));
                    }
                    let up = me.active(&name);
                    let mut s = me.state.lock().unwrap();
                    s.busy.remove(&name);
                    if up {
                        s.failed.insert(
                            name,
                            "it was asked to shut down, and still runs: shut it down from inside, \
                             or force it off"
                                .into(),
                        );
                    }
                });
                Ok(answer)
            }
        }
    }

    /// Asks a machine to shut down: through its guest agent if it runs one,
    /// and by its power button, which a small system may not mind.
    fn power_off(&self, name: &str) -> Result<(), String> {
        // A paused one would see neither.
        self.monitor(name, "cont")
            .map_err(|e| format!("{name}: {e}"))?;
        // It answers only if it will not.
        let _ = self.programs.ask(
            &socket(name, "agent"),
            "guest-shutdown",
            false,
            Duration::from_millis(500),
        );
        self.monitor(name, "system_powerdown")
            .map(drop)
            .map_err(|e| format!("{name}: {e}"))
    }

    fn cut_off(&self, name: &str) -> Result<(), String> {
        self.programs
            .run("systemctl", &["stop", &unit(name)])
            .map(drop)
            .or_else(|e| if self.active(name) { Err(e) } else { Ok(()) })
            .map_err(|e| format!("{name} was not stopped: {e}"))?;
        // That it would not shut down no longer matters.
        self.state.lock().unwrap().failed.remove(name);
        Ok(())
    }

    fn start(&self, name: &str) -> Result<String, String> {
        let _under_way = self.starts.read().unwrap();
        if self.cancelled() {
            return Err("the array is stopping".into());
        }
        let result = self.start_with(name);
        // It runs, or its PCI devices go back to the server.
        self.state.lock().unwrap().pci_starting.remove(name);
        result
    }

    fn start_with(&self, name: &str) -> Result<String, String> {
        let config = self.load(name)?;
        let ready = self.ready()?;
        let spec = &config.spec;
        let dir = ready.folder.join(name);
        let kvm = self.kvm();
        for (needed, file) in [
            (spec.disk_gib > 0, "disk.qcow2"),
            (spec.uefi, uefi_vars(spec)),
        ] {
            let path = dir.join(file);
            if needed && !self.programs.host(&path).is_file() {
                if file == "disk.qcow2" && config.template.is_some() {
                    return Err(
                        "its disk was not finished: remove the machine, and make it anew".into(),
                    );
                }
                return Err(format!("{} is not there", path.display()));
            }
        }
        if let Some(iso) = &spec.iso {
            if !self.programs.host(Path::new(iso)).is_file() {
                return Err(format!(
                    "{iso}, in its CD drive, is not there: take it out, or choose another"
                ));
            }
        }
        let (_, free) = self.memory();
        if (spec.memory_mib << 20) + KEEP_FREE > free {
            return Err(format!(
                "it needs {} MiB of memory, and {} MiB are free for it: stop something else, or \
                 give it less",
                spec.memory_mib,
                free.saturating_sub(KEEP_FREE) >> 20
            ));
        }
        let run = |program: &str, args: &[&str]| self.programs.run(program, args);
        // One that is not there is handed over when it comes.
        let usb = self.usb_nodes(name, spec);
        let (pci, pci_groups) = self.take_pci(name, spec)?;
        run("mkdir", &["-p", "-m", "0700", RUN])?;
        // Left by a run that was cut short.
        for n in 0..spec.nics.len() {
            let _ = run("ip", &["link", "delete", &link(&config, n)]);
        }
        let mut properties: Vec<String> = [
            // Not ended by systemd at a shutdown: the server shuts the machine
            // down. No order between the two, or a server asked to stop while
            // it starts a machine would wait for it, and that for the server.
            "DefaultDependencies=no",
            "KillMode=mixed",
            "TimeoutStopSec=20s",
            "NoNewPrivileges=yes",
            // Reads images whoever owns them, and nothing more.
            "CapabilityBoundingSet=CAP_DAC_OVERRIDE",
            "ProtectSystem=strict",
            "ProtectHome=yes",
            "PrivateTmp=yes",
            "ProtectKernelTunables=yes",
            "ProtectKernelModules=yes",
            "ProtectKernelLogs=yes",
            "ProtectControlGroups=yes",
            "ProtectClock=yes",
            "RestrictSUIDSGID=yes",
            "RestrictNamespaces=yes",
            "RestrictAddressFamilies=AF_UNIX AF_INET AF_NETLINK",
            "LockPersonality=yes",
            "DevicePolicy=closed",
            "DeviceAllow=/dev/kvm rw",
            "DeviceAllow=/dev/net/tun rw",
            "DeviceAllow=/dev/vhost-net rw",
        ]
        .map(String::from)
        .to_vec();
        properties.push(format!("ReadWritePaths={} {RUN}", dir.display()));
        for node in usb.iter().flatten() {
            properties.push(format!("DeviceAllow={node} rw"));
        }
        if !pci_groups.is_empty() {
            properties.push("DeviceAllow=/dev/vfio/vfio rw".into());
            // The devices reach into its memory, which must stay in place.
            properties.push("LimitMEMLOCK=infinity".into());
        }
        for group in &pci_groups {
            properties.push(format!("DeviceAllow=/dev/vfio/{group} rw"));
        }
        // The devices of the cards on the local network, in their order.
        let mut open: Vec<String> = Vec::new();
        let mut through: Vec<String> = Vec::new();
        for (n, nic) in spec.nics.iter().enumerate() {
            let name = link(&config, n);
            properties.push(format!("ExecStopPost=+-/usr/sbin/ip link delete {name}"));
            if nic.network == VmNetwork::Private {
                self.make_bridge()?;
                run(
                    "ip",
                    &["tuntap", "add", "dev", &name, "mode", "tap", "user", "root"],
                )?;
                run("ip", &["link", "set", "dev", &name, "master", BRIDGE, "up"])?;
                through.push(String::new());
                continue;
            }
            let interface = self.lan_interface(nic)?;
            run(
                "ip",
                &[
                    "link", "add", "link", &interface, "name", &name, "address", &nic.mac, "type",
                    "macvtap", "mode", "bridge",
                ],
            )
            .map_err(|e| format!("it cannot be on the network through {interface}: {e}"))?;
            run("ip", &["link", "set", "dev", &name, "up"])?;
            if nic.trunk {
                // The interface's own filter drops the tags of VLANs the
                // server does not know, unless it takes everything.
                run("ip", &["link", "set", "dev", &interface, "promisc", "on"])?;
            }
            let index = run("cat", &[&format!("/sys/class/net/{name}/ifindex")])?;
            open.push(format!("/dev/tap{}", index.trim()));
            through.push(interface);
        }
        if !open.is_empty() {
            // The devices appear once udev has seen them.
            let _ = run("udevadm", &["settle", "--timeout=5"]);
            properties.push("DeviceAllow=char-macvtap rw".into());
        }
        let vhost = self.programs.host(Path::new("/dev/vhost-net")).exists();
        let mut args: Vec<String> = vec![
            format!("--unit={}", unit(name)),
            format!("--description=Virtual machine {name}"),
            "--quiet".into(),
            // Not waited for here: see `cancelled`.
            "--no-block".into(),
            "--collect".into(),
            "--service-type=exec".into(),
        ];
        args.extend(properties.iter().map(|p| format!("--property={p}")));
        args.push("--".into());
        // Its TPM runs beside it, there before QEMU asks for it, and ends
        // with it.
        let tpm = if spec.secure {
            let _ = run("rm", &["-f", &socket(name, "tpm").display().to_string()]);
            format!(
                "{SWTPM} socket --tpm2 --daemon --terminate --tpmstate dir={},mode=0600 \
                 --ctrl type=unixio,path={},mode=0600 && ",
                dir.join(TPM).display(),
                socket(name, "tpm").display()
            )
        } else {
            String::new()
        };
        if !open.is_empty() || !tpm.is_empty() {
            // QEMU takes its places on the local network as descriptors, from
            // 3 on. The paths are of the kernel's making: /dev/tap7.
            let opened: Vec<String> = open
                .iter()
                .enumerate()
                .map(|(n, tap)| format!(" {}<>{tap}", n + 3))
                .collect();
            let script = format!(r#"{tpm}exec "$@"{}"#, opened.concat());
            args.extend(["/bin/sh", "-c", &script, "sh"].map(String::from));
        }
        args.push("/usr/bin/qemu-system-x86_64".into());
        args.extend(qemu_args(&config, &dir, kvm, vhost, &usb, &pci));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let since = run("date", &["+%s"]).unwrap_or_default();
        let result = run("systemd-run", &args).map(drop).and_then(|()| {
            // Up once its monitor answers.
            let asked = Instant::now();
            loop {
                match self.monitor(name, "query-status") {
                    Ok(_) => return Ok(()),
                    Err(_) if self.cancelled() => {
                        return Err("the array is stopping".to_string());
                    }
                    // It may not have begun yet.
                    Err(_)
                        if asked.elapsed() > self.programs.patience(Duration::from_secs(4))
                            && !self.active(name) =>
                    {
                        return Err("it ended as it started".to_string());
                    }
                    Err(e) if asked.elapsed() > self.programs.patience(Duration::from_secs(20)) => {
                        return Err(e);
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(200)),
                }
            }
        });
        if let Err(e) = result {
            let _ = self.cut_off(name);
            // QEMU says why in the journal.
            let said = run(
                "journalctl",
                &[
                    "-u",
                    &unit(name),
                    "--since",
                    &format!("@{}", since.trim()),
                    "-o",
                    "cat",
                    "-q",
                    "-n",
                    "20",
                    "--no-pager",
                ],
            )
            .unwrap_or_default();
            let why = said
                .lines()
                .rfind(|l| l.contains("qemu-system") || l.contains("swtpm"))
                .unwrap_or(&e);
            return Err(format!("{name} did not start: {why}"));
        }
        let mut s = self.state.lock().unwrap();
        s.asked.remove(name);
        s.usb.insert(name.into(), usb);
        s.through.insert(name.into(), through);
        Ok(format!("{name} is started"))
    }

    /// The interface of the server's a card on the local network goes
    /// through: the one chosen, or the one with the way out; for a card on
    /// a VLAN that VLAN's own over it, made if it is not there.
    fn lan_interface(&self, nic: &VmNic) -> Result<String, String> {
        let run = |args: &[&str]| self.programs.run("ip", args);
        let found = self.interfaces();
        let base = match &nic.interface {
            Some(i) => i.clone(),
            None => {
                let gateways = crate::system::gateways_in(
                    &run(&["-j", "route", "show", "default"]).unwrap_or_default(),
                );
                let up = || found.iter().filter(|i| i.up && i.vlan.is_none());
                up().find(|i| gateways.iter().any(|(d, _)| *d == i.name))
                    .or_else(|| up().next())
                    .map(|i| i.name.clone())
                    .ok_or(
                        "no network interface has a link: connect one, or use the private network",
                    )?
            }
        };
        let Some(id) = nic.vlan else {
            return Ok(base);
        };
        if found.iter().any(|i| i.name == base && i.vlan.is_some()) {
            return Err(format!(
                "{base} is a VLAN's own interface: choose the one it is over, or no VLAN"
            ));
        }
        let name = crate::system::vlan_name(&base, id);
        if !found.iter().any(|i| i.name == name) {
            // Without an address of the server's; it stays until a restart.
            let id = id.to_string();
            run(&[
                "link", "add", "link", &base, "name", &name, "type", "vlan", "id", &id,
            ])
            .map_err(|e| format!("VLAN {id} was not made on {base}: {e}"))?;
            run(&["link", "set", "dev", &name, "up"])?;
        }
        Ok(name)
    }

    /// Makes the private network, unless it is there: a bridge on which
    /// systemd-networkd gives out addresses, and shares the server's way
    /// out.
    fn make_bridge(&self) -> Result<(), String> {
        let run = |program: &str, args: &[&str]| self.programs.run(program, args);
        if self.state.lock().unwrap().private.is_none() {
            let base = free_subnet(&run("ip", &["-j", "route", "show"])?)
                .ok_or("the private network's usual addresses are all in use on this network")?;
            let folder = Path::new("/run/systemd/network");
            run("mkdir", &["-p", &folder.display().to_string()])?;
            self.programs.write(
                &folder.join(format!("30-{BRIDGE}.netdev")),
                &format!("[NetDev]\nName={BRIDGE}\nKind=bridge\n"),
            )?;
            self.programs.write(
                &folder.join(format!("30-{BRIDGE}.network")),
                &format!(
                    "[Match]\nName={BRIDGE}\n\n[Link]\nRequiredForOnline=no\n\n[Network]\n\
                     Address={base}.1/24\nConfigureWithoutCarrier=yes\nLinkLocalAddressing=no\n\
                     IPv6AcceptRA=no\nDHCPServer=yes\n\n[DHCPServer]\n\
                     PoolOffset=10\nPoolSize=200\nEmitDNS=yes\n"
                ),
            )?;
            // systemd-networkd is not root: it must be able to read them.
            for (mode, path) in [
                ("0755", folder.to_path_buf()),
                ("0644", folder.join(format!("30-{BRIDGE}.netdev"))),
                ("0644", folder.join(format!("30-{BRIDGE}.network"))),
            ] {
                run("chmod", &[mode, &path.display().to_string()])?;
            }
            run("networkctl", &["reload"])?;
            let asked = Instant::now();
            while !run("ip", &["-j", "address", "show", "dev", BRIDGE])
                .is_ok_and(|a| a.contains(&format!("{base}.1")))
            {
                if asked.elapsed() > self.programs.patience(Duration::from_secs(15)) {
                    return Err("the private network did not come up".into());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            self.state.lock().unwrap().private = Some(PrivateNetwork {
                bridge: BRIDGE.into(),
                subnet: format!("{base}.0/24"),
                gateway: format!("{base}.1"),
            });
        }
        // Its way out shares the server's address. networkd could do this
        // (IPMasquerade), but forwards IPv6 for the whole system with it.
        let subnet = self
            .state
            .lock()
            .unwrap()
            .private
            .as_ref()
            .map(|p| p.subnet.clone())
            .unwrap_or_default();
        run("sysctl", &["-q", "-w", "net.ipv4.ip_forward=1"])?;
        // Docker, while it runs, drops what is forwarded unless a rule
        // lets it through.
        for (table, chain, rule) in [
            (
                "nat",
                "POSTROUTING",
                &["-s", &subnet, "!", "-d", &subnet, "-j", "MASQUERADE"][..],
            ),
            ("filter", "FORWARD", &["-i", BRIDGE, "-j", "ACCEPT"][..]),
            (
                "filter",
                "FORWARD",
                &[
                    "-o",
                    BRIDGE,
                    "-m",
                    "conntrack",
                    "--ctstate",
                    "RELATED,ESTABLISHED",
                    "-j",
                    "ACCEPT",
                ][..],
            ),
        ] {
            let with = |what| [&["-w", "-t", table, what, chain][..], rule].concat();
            if run("iptables", &with("-C")).is_err() {
                run("iptables", &with("-I"))?;
            }
        }
        Ok(())
    }

    /// The disc images (`.iso`), and disk images ([`DISK_IMAGES`]), in the
    /// shares, near their tops.
    pub fn images(&self) -> Vec<String> {
        const MOST: usize = 500;
        let root = Path::new("/mnt/user");
        let mut found = Vec::new();
        let mut folders = vec![(root.to_path_buf(), 0)];
        let mut seen = 0;
        while let Some((folder, depth)) = folders.pop() {
            seen += 1;
            if seen > 2000 || found.len() >= MOST {
                break;
            }
            for e in std::fs::read_dir(self.programs.host(&folder))
                .into_iter()
                .flatten()
                .flatten()
            {
                let Ok(name) = e.file_name().into_string() else {
                    continue;
                };
                let path = folder.join(&name);
                match e.file_type() {
                    Ok(t) if t.is_dir() && depth < 3 && !name.starts_with('.') => {
                        folders.push((path, depth + 1));
                    }
                    Ok(t) if t.is_file() && is_image(&name) => {
                        found.push(path.display().to_string());
                    }
                    _ => {}
                }
            }
        }
        found.sort();
        found.truncate(MOST);
        found
    }

    /// Opens the screen of a running machine: a VNC connection.
    #[cfg(target_os = "linux")]
    fn open_screen(&self, name: &str) -> Result<std::os::fd::OwnedFd, String> {
        self.load(name)?;
        if self.ready().is_err() || !self.active(name) {
            return Err(format!("{name} is not running"));
        }
        std::os::unix::net::UnixStream::connect(self.programs.host(&socket(name, "vnc")))
            .map(Into::into)
            .map_err(|e| format!("{name}'s screen: {e}"))
    }
}

/// The space a sparse file takes.
#[cfg(unix)]
fn used(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.blocks() * 512)
}
#[cfg(not(unix))]
fn used(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

fn cpus() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    /// A pretend system in a folder: units started and stopped, a monitor
    /// that takes a power button if `obeys`.
    #[derive(Clone)]
    struct Fake {
        root: PathBuf,
        ran: Arc<Mutex<Vec<String>>>,
        units: Arc<Mutex<BTreeSet<String>>>,
        obeys: Arc<Mutex<bool>>,
        /// The USB device QEMU says a machine has.
        has: Arc<Mutex<String>>,
        /// What a download brings, how the CD drive is, and whether a guest
        /// agent answers.
        brings: Arc<Mutex<String>>,
        locked: Arc<Mutex<bool>>,
        agent: Arc<Mutex<bool>>,
        /// How long a unit takes to start.
        starts_in: Arc<Mutex<Duration>>,
    }

    impl Fake {
        fn last(&self, start: &str) -> String {
            let ran = self.ran.lock().unwrap();
            ran.iter()
                .rfind(|r| r.starts_with(start))
                .cloned()
                .unwrap_or_default()
        }
    }

    #[cfg(unix)]
    impl Fake {
        /// What the kernel does when told of a PCI device's driver.
        fn kernel(&self, path: &str, text: &str) {
            let pci = self.host(Path::new("/sys/bus/pci"));
            let driver = |slot: &str| pci.join("devices").join(slot).join("driver");
            let held = |slot: &str| pci.join("drivers/vfio-pci").join(slot);
            if path.ends_with("driver_override") {
                std::fs::write(self.host(Path::new(path)), text).unwrap();
            } else if path.ends_with("unbind") {
                std::fs::remove_file(driver(text)).unwrap();
                let _ = std::fs::remove_file(held(text));
            } else if path.ends_with("drivers_probe") {
                let over = driver(text).with_file_name("driver_override");
                let name = match std::fs::read_to_string(over).unwrap().as_str() {
                    "" => "igc",
                    _ => {
                        std::fs::write(held(text), "").unwrap();
                        "vfio-pci"
                    }
                };
                std::os::unix::fs::symlink(format!("../../drivers/{name}"), driver(text)).unwrap();
            }
        }
    }

    impl Programs for Fake {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            let line = format!("{program} {}", args.join(" "));
            self.ran.lock().unwrap().push(line.clone());
            if program == "systemd-run" {
                std::thread::sleep(*self.starts_in.lock().unwrap());
            }
            let mut units = self.units.lock().unwrap();
            Ok(match (program, args) {
                ("systemctl", ["is-active", _, u]) => {
                    return units.contains(*u).then(String::new).ok_or("inactive".into());
                }
                ("systemctl", ["stop", u]) => {
                    units.remove(*u);
                    String::new()
                }
                // The kernel's files, for a PCI device.
                ("sh", ["-c", _, "sh", path, text]) => {
                    #[cfg(unix)]
                    self.kernel(path, text);
                    let _ = (path, text);
                    String::new()
                }
                ("systemd-run", _) => {
                    units.insert(args[0].trim_start_matches("--unit=").into());
                    String::new()
                }
                ("qemu-img", ["create", .., path, _]) | ("cp", [_, path]) => {
                    std::fs::write(self.host(Path::new(path)), "x").unwrap();
                    String::new()
                }
                ("cat", _) => "7\n".into(),
                ("ip", ["-d", ..]) => {
                    r#"[{"ifname":"enp1s0","link_type":"ether","operstate":"DOWN","address":"a","addr_info":[]},
                        {"ifname":"enp2s0","link_type":"ether","operstate":"UP","address":"b","addr_info":[]}]"#
                        .into()
                }
                ("ip", ["-j", "route", "show"]) => {
                    r#"[{"dst":"192.168.0.0/17","dev":"enp2s0"}]"#.into()
                }
                ("ip", ["-j", "address", ..]) => "192.168.222.1".into(),
                ("iptables", ["-w", "-t", _, "-C", ..]) => return Err("no such rule".into()),
                _ => String::new(),
            })
        }
        fn write(&self, path: &Path, text: &str) -> Result<(), String> {
            let path = self.host(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).map_err(|e| e.to_string())
        }
        fn host(&self, path: &Path) -> PathBuf {
            match path.strip_prefix(&self.root) {
                Ok(_) => path.to_path_buf(),
                Err(_) => self.root.join(path.strip_prefix("/").unwrap_or(path)),
            }
        }
        fn mounted(&self, point: &Path) -> bool {
            point.is_dir()
        }
        fn free(&self, _: &Path) -> Option<u64> {
            Some(1 << 40)
        }
        fn ask(&self, path: &Path, command: &str, _: bool, _: Duration) -> Result<Value, String> {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            self.ran.lock().unwrap().push(format!("{name}: {command}"));
            if command == "system_powerdown" && *self.obeys.lock().unwrap() {
                self.units.lock().unwrap().remove(&unit(&name));
            }
            if command.starts_with("guest-") && !*self.agent.lock().unwrap() {
                return Err("no agent".into());
            }
            match command {
                "guest-info" => return Ok(json!({"version": "10.0"})),
                "guest-get-osinfo" => return Ok(json!({"pretty-name": "Debian"})),
                "guest-network-get-interfaces" => return Ok(json!([])),
                "query-block" => {
                    let ran = self.ran.lock().unwrap();
                    let disc = ran
                        .iter()
                        .rfind(|r| r.contains("change-medium") || r.contains("eject"));
                    let file = Path::new("/mnt/disk1/vms/.guest-tools").join(vm_tools::file_name());
                    let ours = disc.is_some_and(|d| d.contains(vm_tools::FOLDER));
                    return Ok(json!([{"device": "cd0", "inserted":
                        {"file": if ours { file.display().to_string() } else { String::new() }}}]));
                }
                _ => {}
            }
            if (command.contains("change-medium") || command.contains("eject"))
                && *self.locked.lock().unwrap()
            {
                return Err("Device 'cd0' is locked and force was not specified".into());
            }
            if command.contains("qom-get") {
                return Ok(json!(*self.has.lock().unwrap()));
            }
            Ok(json!({"status": "running"}))
        }
        fn download(
            &self,
            url: &str,
            path: &Path,
            _: u64,
            go_on: &dyn Fn(u64, u64) -> bool,
        ) -> Result<(), String> {
            self.ran.lock().unwrap().push(format!("download {url}"));
            let brings = self.brings.lock().unwrap().clone();
            std::fs::write(self.host(path), &brings).unwrap();
            let endless = brings == "for ever";
            loop {
                if !endless {
                    break;
                }
                if !go_on(vm_tools::BYTES / 2, vm_tools::BYTES) {
                    return Err("stopped".into());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }
        fn sha256(&self, path: &Path) -> Result<String, String> {
            let text = std::fs::read_to_string(self.host(path)).unwrap();
            Ok(if text == "the disc" {
                vm_tools::SHA256.into()
            } else {
                "0".into()
            })
        }
        fn patience(&self, _: Duration) -> Duration {
            Duration::from_millis(30)
        }
    }

    fn spec(name: &str) -> VmSpec {
        VmSpec {
            name: name.into(),
            cpus: 1,
            memory_mib: 1024,
            disk_gib: 20,
            uefi: true,
            nics: vec![VmNic::on(VmNetwork::Lan)],
            ..VmSpec::default()
        }
    }

    #[test]
    fn what_is_refused() {
        assert_eq!(spec("web").check(), Ok(()));
        let with = |f: &dyn Fn(&mut VmSpec)| {
            let mut s = spec("web");
            f(&mut s);
            s.check()
        };
        for bad in ["", "Web", "-x", "a b", "a/b"] {
            assert!(with(&|s| s.name = bad.into()).is_err(), "{bad}");
        }
        assert!(with(&|s| s.cpus = 0).is_err());
        assert!(with(&|s| s.memory_mib = 10).is_err());
        assert!(with(&|s| s.disk_gib = 0).is_err(), "nothing to start");
        assert!(with(&|s| s.secure = true).is_ok());
        assert!(with(&|s| (s.secure, s.uefi) = (true, false)).is_err());
        for (iso, ok) in [
            ("/mnt/user/isos/a, b.iso", true),
            ("/etc/shadow", false),
            ("/dev/sda", false),
            ("/mnt/../dev/sda", false),
            ("isos/a.iso", false),
        ] {
            assert_eq!(with(&|s| s.iso = Some(iso.into())).is_ok(), ok, "{iso}");
        }
        assert!(with(&|s| s.nics[0].interface = Some("-d eth0".into())).is_err());
        assert!(with(&|s| s.nics = vec![VmNic::default(); 8]).is_ok());
        assert!(with(&|s| s.nics = vec![VmNic::default(); 9]).is_err());
        let nic = VmNic {
            mac: "52:54:00:00:00:01".into(),
            ..VmNic::default()
        };
        assert!(with(&|s| s.nics = vec![nic.clone(); 2]).is_err());
    }

    // Paths are the system's.
    #[cfg(unix)]
    #[test]
    fn hardware() {
        let mut c = VmConfig {
            spec: spec("web"),
            uuid: "0123abcd-4567-4abc-8def-0123456789ab".into(),
            machine: MACHINE.into(),
            template: None,
        };
        c.spec.nics[0].mac = "52:54:00:00:00:01".into();
        let line = |c: &VmConfig, kvm| {
            qemu_args(c, Path::new("/mnt/disk1/vms/web"), kvm, true, &[], &[]).join(" ")
        };
        let l = line(&c, true);
        for part in [
            "-machine pc-q35-10.0,accel=kvm,hpet=off",
            "-cpu host ",
            "virtio-blk-pci,drive=disk0,bootindex=1",
            "file=/mnt/disk1/vms/web/uefi-vars.fd",
            "tap,id=net0,fd=3,vhost=on",
            "virtio-net-pci,netdev=net0,mac=52:54:00:00:00:01",
        ] {
            assert!(l.contains(part), "{part} not in {l}");
        }
        assert!(
            !l.contains("net1") && !l.contains("tpm") && !l.contains("smm"),
            "{l}"
        );
        c.spec.secure = true;
        let l = line(&c, true);
        for part in [
            "accel=kvm,hpet=off,smm=on",
            "readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.secboot.fd",
            "file=/mnt/disk1/vms/web/uefi-vars-secure.fd",
            "path=/run/paritas/vms/web.tpm",
            "tpm-crb,tpmdev=tpm0",
        ] {
            assert!(l.contains(part), "{part} not in {l}");
        }
        c.spec.secure = false;
        c.spec.os = GuestOs::Windows;
        c.spec.uefi = false;
        c.spec.nics = vec![VmNic {
            mac: "52:54:00:00:00:02".into(),
            ..VmNic::on(VmNetwork::Private)
        }];
        c.spec.iso = Some("/mnt/user/isos/a, b.iso".into());
        let l = line(&c, false);
        for part in [
            "accel=tcg",
            "base=localtime",
            "ide-hd,bus=ide.0,drive=disk0",
            "file=/mnt/user/isos/a,, b.iso",
            "ifname=pvmt0123abcd450,",
            "e1000e,netdev=net0,mac=52:54:00:00:00:02",
        ] {
            assert!(l.contains(part), "{part} not in {l}");
        }
        assert!(!l.contains("pflash") && !l.contains("fd=3"), "{l}");
        assert!(link(&c, 0).len() <= 15);

        // Several, of either kind and model.
        let lan = |model: Option<NicModel>| VmNic {
            model,
            ..VmNic::default()
        };
        c.spec.nics.push(lan(Some(NicModel::Virtio)));
        c.spec.nics.push(lan(None));
        let l = line(&c, true);
        for part in [
            "tap,id=net1,fd=3,vhost=on -device virtio-net-pci,netdev=net1",
            "tap,id=net2,fd=4 -device e1000e,netdev=net2",
        ] {
            assert!(l.contains(part), "{part} not in {l}");
        }
    }

    #[test]
    fn networks() {
        assert!(overlap("192.168.0.0/16", "192.168.122.0/24"));
        assert!(!overlap("192.168.1.0/24", "192.168.122.0/24"));
        assert_eq!(free_subnet("[]"), Some("192.168.122"));
        assert_eq!(
            free_subnet(r#"[{"dst":"default","dev":"a"},{"dst":"192.168.64.0/18","dev":"a"}]"#),
            Some("192.168.222")
        );
        let neigh = r#"[{"dst":"fe80::1","lladdr":"52:54:00:00:00:02"},
            {"dst":"192.168.122.14","lladdr":"52:54:00:00:00:02"},{"dst":"192.168.122.9"}]"#;
        assert_eq!(
            neighbour(neigh, "52:54:00:00:00:02").as_deref(),
            Some("192.168.122.14")
        );
        let status = r#"{"Name":"pvm0","DHCPServer":{"Leases":[
            {"ClientId":[1,82,84,0,0,0,2],"Address":[192,168,122,60]},
            {"ClientId":[255,1,2],"Address":[192,168,122,61],"HardwareAddress":[82,84,0,0,0,3]}]}}"#;
        assert_eq!(
            leased(status, "52:54:00:00:00:02").as_deref(),
            Some("192.168.122.60")
        );
        assert_eq!(
            leased(status, "52:54:00:00:00:03").as_deref(),
            Some("192.168.122.61")
        );
        assert_eq!(leased(status, "52:54:00:00:00:04"), None);
        assert_eq!(leased("", "52:54:00:00:00:04"), None);
        let agent = json!([
            {"name":"lo","hardware-address":"00:00:00:00:00:00","ip-addresses":[{"ip-address":"127.0.0.1"}]},
            {"name":"eth0","hardware-address":"52:54:00:00:00:01","ip-addresses":[
                {"ip-address":"fe80::1"},{"ip-address":"2001:db8::5"},{"ip-address":"192.0.2.7"}]}
        ]);
        assert_eq!(
            agent_addresses(&agent),
            [("52:54:00:00:00:01".to_string(), "192.0.2.7".to_string())]
        );
    }

    #[test]
    fn made_run_and_removed() {
        let root = std::env::temp_dir().join(format!("paritas-vms-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mount = root.join("mnt");
        std::fs::create_dir_all(mount.join("disk1")).unwrap();
        std::fs::create_dir_all(root.join("proc")).unwrap();
        std::fs::write(
            root.join("proc/meminfo"),
            "MemTotal: 8388608 kB\nMemAvailable: 4194304 kB\n",
        )
        .unwrap();
        let fake = Fake {
            root: root.clone(),
            ran: Arc::default(),
            units: Arc::default(),
            obeys: Arc::new(Mutex::new(true)),
            has: Arc::default(),
            brings: Arc::default(),
            locked: Arc::default(),
            agent: Arc::default(),
            starts_in: Arc::default(),
        };
        let vms = Arc::new(Vms::with_programs(
            Some(root.join("vms.json")),
            root.join("machines"),
            Box::new(fake.clone()),
        ));
        assert!(Arc::new(Vms::default()).set(Some(true), None).is_err());
        assert!(vms.save(spec("web"), true).unwrap_err().contains("are off"));
        assert!(vms.set(Some(true), Some("usb")).is_err(), "not the stick");
        vms.set(Some(true), None).unwrap();
        assert!(
            vms.save(spec("web"), true)
                .unwrap_err()
                .contains("start it first")
        );
        vms.array_started(&mount);
        assert!(vms.info().ready, "{:?}", vms.info());

        // Made, with its disk and UEFI variables.
        let mut big = spec("web");
        big.memory_mib = 8000;
        assert!(vms.save(big, true).unwrap_err().contains("MiB of memory"));
        let mut disc = spec("web");
        disc.iso = Some("/mnt/user/none.iso".into());
        assert!(vms.save(disc, true).unwrap_err().contains("no such image"));
        vms.save(spec("web"), true).unwrap();
        assert!(vms.save(spec("web"), true).is_err(), "there already");
        let dir = mount.join("disk1/vms/web");
        assert!(dir.join("disk.qcow2").is_file() && dir.join("uefi-vars.fd").is_file());
        let kept = vms.load("web").unwrap();

        // On the local network through the interface with a link.
        assert_eq!(vms.act("web", "start").unwrap(), "web is started");
        let line = fake.last("systemd-run");
        assert!(line.contains("--unit=paritas-vm-web.service"), "{line}");
        assert!(
            line.contains(r#"exec "$@" 3<>/dev/tap7 sh /usr/bin/qemu-system-x86_64 "#),
            "{line}"
        );
        assert!(fake.last("ip link add").contains("link enp2s0 "), "{line}");
        let info = &vms.info().machines[0];
        assert_eq!(info.state, "running");
        assert_eq!(info.through, ["enp2s0"]);
        assert!(vms.act("web", "start").is_err());
        assert!(
            vms.save(spec("web"), false)
                .unwrap_err()
                .contains("is running")
        );
        assert!(vms.remove("web", true).unwrap_err().contains("is running"));
        assert!(vms.act("web", "explode").is_err());
        vms.act("web", "pause").unwrap();
        assert_eq!(fake.last("web: s"), "web: stop");

        // Shut down when asked.
        vms.act("web", "shutdown").unwrap();
        assert_eq!(fake.last("web: guest-s"), "web: guest-shutdown");
        let wait = Instant::now();
        while vms.info().machines[0].busy.is_some() && wait.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(vms.info().machines[0].state, "stopped");

        // Changed: its identity stays, its disk only grows.
        let mut s = spec("web");
        s.disk_gib = 10;
        assert!(
            vms.save(s.clone(), false)
                .unwrap_err()
                .contains("not smaller")
        );
        s.disk_gib = 30;
        s.nics = vec![VmNic::on(VmNetwork::Private)];
        s.autostart = true;
        vms.save(s, false).unwrap();
        assert!(fake.last("qemu-img").contains("resize"));
        assert_eq!(vms.load("web").unwrap().uuid, kept.uuid);
        assert!(vms.set(None, Some("disk2")).unwrap_err().contains("disks"));

        // Several network cards: each keeps its MAC address, and goes where
        // it is set to, through a VLAN made for it or as a trunk.
        let mut s = vms.load("web").unwrap().spec;
        let mac = s.nics[0].mac.clone();
        s.nics[0].mac.clear();
        s.nics.push(VmNic::parse("lan,vlan=20").unwrap());
        s.nics
            .push(VmNic::parse("lan,interface=enp1s0,trunk").unwrap());
        vms.save(s, false).unwrap();
        let s = vms.load("web").unwrap().spec;
        assert_eq!(s.nics[0].mac, mac);
        assert!(s.nics[1].mac.starts_with("52:54:00:") && s.nics[1].mac != s.nics[2].mac);
        let mut twin = spec("twin");
        twin.nics[0].mac = mac.clone();
        assert!(vms.save(twin, true).unwrap_err().contains("web has"));
        vms.act("web", "start").unwrap();
        assert_eq!(vms.info().machines[0].through, ["", "enp2s0.20", "enp1s0"]);
        let ran = fake.ran.lock().unwrap().join("\n");
        for part in [
            "ip link add link enp2s0 name enp2s0.20 type vlan id 20",
            "ip link set dev enp1s0 promisc on",
            "ip link add link enp2s0.20 name pvml",
        ] {
            assert!(ran.contains(part), "{part} not in {ran}");
        }
        assert!(
            fake.last("systemd-run")
                .contains("3<>/dev/tap7 4<>/dev/tap7")
        );
        vms.act("web", "force-off").unwrap();

        // Started with the array, on the private network, whose addresses
        // are not those of the local one.
        vms.array_stopping().unwrap();
        vms.array_started(&mount);
        let info = vms.info();
        assert_eq!(info.machines[0].state, "running");
        assert_eq!(info.private.unwrap().subnet, "192.168.222.0/24");
        assert!(fake.last("iptables").contains("-I FORWARD"));

        // One that ignores its power button is cut off, and that is told.
        let told = Arc::new(Mutex::new(Vec::new()));
        let t = told.clone();
        vms.set_tell(move |s, _| t.lock().unwrap().push(s.to_string()));
        *fake.obeys.lock().unwrap() = false;
        vms.array_stopping().unwrap();
        assert!(fake.units.lock().unwrap().is_empty());
        assert!(told.lock().unwrap()[0].contains("cut off"));

        // Removed, keeping its disk, then with it.
        vms.array_started(&mount);
        vms.act("web", "force-off").unwrap();
        assert!(vms.remove("web", false).unwrap().contains("disk is kept"));
        assert!(dir.join("disk.qcow2").is_file());
        assert!(vms.save(spec("web"), true).unwrap_err().contains("already"));
        vms.save(spec("other"), true).unwrap();
        vms.remove("other", true).unwrap();
        assert!(!mount.join("disk1/vms/other").exists());
        assert!(vms.info().machines.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A USB device is given at the start, taken back when it is pulled
    /// out, and given again as what it has become when it is back.
    #[cfg(unix)]
    #[test]
    fn usb_devices() {
        let root = std::env::temp_dir().join(format!("paritas-vm-usb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mount = root.join("mnt");
        std::fs::create_dir_all(mount.join("disk1")).unwrap();
        let port = root.join("sys/bus/usb/devices/1-4");
        let plug = |number: &str| {
            std::fs::create_dir_all(&port).unwrap();
            for (f, v) in [
                ("idVendor", "10c4"),
                ("idProduct", "ea60"),
                ("busnum", "1"),
                ("devnum", number),
                ("serial", "A1"),
                ("product", "Zigbee"),
                ("bDeviceClass", "00"),
            ] {
                std::fs::write(port.join(f), v).unwrap();
            }
        };
        for (f, v) in [
            (
                "proc/meminfo",
                "MemTotal: 8000000 kB\nMemAvailable: 7000000 kB\n",
            ),
            ("usr/share/OVMF/OVMF_CODE_4M.fd", "x"),
            ("dev/kvm", ""),
        ] {
            let f = root.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, v).unwrap();
        }
        let fake = Fake {
            root: root.clone(),
            ran: Arc::default(),
            units: Arc::default(),
            obeys: Arc::new(Mutex::new(true)),
            has: Arc::default(),
            brings: Arc::default(),
            locked: Arc::default(),
            agent: Arc::default(),
            starts_in: Arc::default(),
        };
        let new = || {
            Arc::new(Vms::with_programs(
                Some(root.join("vms.json")),
                root.join("machines"),
                Box::new(fake.clone()),
            ))
        };
        let vms = new();
        vms.set(Some(true), None).unwrap();
        vms.array_started(&mount);
        plug("5");
        let choice = vms.info().usb[0].clone();
        assert_eq!(choice.pick.serial.as_deref(), Some("A1"));
        for name in ["home", "other"] {
            let mut s = spec(name);
            s.nics = Vec::new();
            s.usb = vec![choice.pick.clone()];
            vms.save(s, true).unwrap();
        }
        let mut twice = spec("twice");
        twice.usb = vec![choice.pick.clone(), choice.pick.clone()];
        assert!(vms.save(twice, true).unwrap_err().contains("twice"));

        // Given at the start, and to one machine only.
        vms.act("home", "start").unwrap();
        let line = fake.last("systemd-run");
        assert!(
            line.contains("--property=DeviceAllow=/dev/bus/usb/001/005 rw"),
            "{line}"
        );
        assert!(
            line.contains("usb-host,id=usb-given0,hostdevice=/dev/bus/usb/001/005"),
            "{line}"
        );
        vms.act("other", "start").unwrap();
        assert!(!fake.last("systemd-run").contains("usb-host"));
        let there = |vms: &Vms| {
            let all = vms.info().machines;
            all.into_iter().map(|m| m.usb_there).collect::<Vec<_>>()
        };
        assert_eq!(there(&vms), [[true], [false]]);
        vms.act("other", "force-off").unwrap();
        let count = || fake.ran.lock().unwrap().len();
        let asked = |start: &str| fake.last(start);

        // Nothing changed: nothing is done.
        vms.watch_usb();
        assert!(!asked("home: {").contains("device_"));

        // Pulled out, and back as another number.
        std::fs::remove_dir_all(&port).unwrap();
        vms.watch_usb();
        assert!(asked("home: {").contains("device_del"));
        assert_eq!(there(&vms)[0], [false]);
        plug("9");
        vms.watch_usb();
        assert_eq!(
            asked("systemctl set-property"),
            "systemctl set-property --runtime paritas-vm-home.service \
             DeviceAllow=/dev/bus/usb/001/009 rw"
        );
        let add = asked("home: {");
        assert!(
            add.contains("device_add") && add.contains("001/009"),
            "{add}"
        );
        assert_eq!(there(&vms)[0], [true]);

        // A server started anew asks QEMU what the machine has.
        *fake.has.lock().unwrap() = "/dev/bus/usb/001/009".into();
        let vms = new();
        vms.array_started(&mount);
        let before = count();
        vms.watch_usb();
        assert_eq!(there(&vms)[0], [true]);
        let since = fake.ran.lock().unwrap()[before..].join("\n");
        assert!(!since.contains("device_"), "{since}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A PCI device is taken from the server at the start, by one machine
    /// only, and given back once it is off; not the way onto the network.
    #[cfg(unix)]
    #[test]
    fn pci_devices() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("paritas-vm-pci-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mount = root.join("mnt");
        std::fs::create_dir_all(mount.join("disk1")).unwrap();
        std::fs::create_dir_all(root.join("proc")).unwrap();
        std::fs::write(
            root.join("proc/meminfo"),
            "MemTotal: 8388608 kB\nMemAvailable: 8388608 kB\n",
        )
        .unwrap();
        let sys = root.join("sys");
        std::fs::create_dir_all(sys.join("bus/pci/drivers/vfio-pci")).unwrap();
        std::fs::create_dir_all(sys.join("class/net")).unwrap();
        // The interfaces of the pretend `ip`: only the second has a link.
        for (slot, interface, group) in [
            ("0000:01:00.0", "enp1s0", "7"),
            ("0000:02:00.0", "enp2s0", "8"),
        ] {
            let dir = sys.join("bus/pci/devices").join(slot);
            std::fs::create_dir_all(&dir).unwrap();
            for (f, v) in [
                ("vendor", "0x8086"),
                ("device", "0x15f3"),
                ("class", "0x020000"),
            ] {
                std::fs::write(dir.join(f), v).unwrap();
            }
            symlink("../../drivers/igc", dir.join("driver")).unwrap();
            symlink(
                format!("../../../kernel/iommu_groups/{group}"),
                dir.join("iommu_group"),
            )
            .unwrap();
            symlink(
                format!("../../devices/pci0000:00/{slot}/net/{interface}"),
                sys.join("class/net").join(interface),
            )
            .unwrap();
        }
        let fake = Fake {
            root: root.clone(),
            ran: Arc::default(),
            units: Arc::default(),
            obeys: Arc::new(Mutex::new(true)),
            has: Arc::default(),
            brings: Arc::default(),
            locked: Arc::default(),
            agent: Arc::default(),
            starts_in: Arc::default(),
        };
        let vms = Arc::new(Vms::with_programs(
            Some(root.join("vms.json")),
            root.join("machines"),
            Box::new(fake.clone()),
        ));
        vms.set(Some(true), None).unwrap();
        vms.array_started(&mount);
        let choices = vms.info().pci_devices;
        let words: Vec<_> = choices
            .iter()
            .map(|c| (c.pick.slot.as_str(), c.refused.is_some()))
            .collect();
        assert_eq!(words, [("0000:01:00.0", false), ("0000:02:00.0", true)]);
        for (name, at) in [("router", 0), ("other", 0), ("bad", 1)] {
            let mut s = spec(name);
            s.nics.clear();
            s.pci = vec![choices[at].pick.clone()];
            vms.save(s, true).unwrap();
        }
        let driver = |slot: &str| {
            let link = std::fs::read_link(sys.join("bus/pci/devices").join(slot).join("driver"));
            link.unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        let e = vms.act("bad", "start").unwrap_err();
        assert!(e.contains("only way onto the network"), "{e}");
        assert_eq!(driver("0000:02:00.0"), "igc");

        vms.act("router", "start").unwrap();
        assert_eq!(driver("0000:01:00.0"), "vfio-pci");
        let line = fake.last("systemd-run");
        for part in [
            "--property=DeviceAllow=/dev/vfio/7 rw",
            "--property=LimitMEMLOCK=infinity",
            "vfio-pci,host=0000:01:00.0,bus=given0",
        ] {
            assert!(line.contains(part), "{part} not in {line}");
        }
        let e = vms.act("other", "start").unwrap_err();
        assert!(e.contains("router, which is running, has"), "{e}");
        // While it runs it keeps it; after that the server has it back.
        vms.return_pci();
        assert_eq!(driver("0000:01:00.0"), "vfio-pci");
        vms.act("router", "force-off").unwrap();
        vms.return_pci();
        assert_eq!(driver("0000:01:00.0"), "igc");
        let count = fake.ran.lock().unwrap().len();
        vms.return_pci();
        assert_eq!(fake.ran.lock().unwrap().len(), count, "nothing to do");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The array stops as a machine is being started: that one is ended too,
    /// and no other starts any more.
    #[cfg(unix)]
    #[test]
    fn stopped_while_one_starts() {
        let root = std::env::temp_dir().join(format!("paritas-vm-starts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mount = root.join("mnt");
        std::fs::create_dir_all(mount.join("disk1")).unwrap();
        std::fs::create_dir_all(root.join("proc")).unwrap();
        std::fs::write(
            root.join("proc/meminfo"),
            "MemTotal: 8388608 kB\nMemAvailable: 8388608 kB\n",
        )
        .unwrap();
        let fake = Fake {
            root: root.clone(),
            ran: Arc::default(),
            units: Arc::default(),
            obeys: Arc::new(Mutex::new(true)),
            has: Arc::default(),
            brings: Arc::default(),
            locked: Arc::default(),
            agent: Arc::default(),
            starts_in: Arc::default(),
        };
        let vms = Arc::new(Vms::with_programs(
            Some(root.join("vms.json")),
            root.join("machines"),
            Box::new(fake.clone()),
        ));
        vms.set(Some(true), None).unwrap();
        vms.array_started(&mount);
        for name in ["one", "two"] {
            vms.save(spec(name), true).unwrap();
        }
        *fake.starts_in.lock().unwrap() = Duration::from_millis(400);
        std::thread::scope(|s| {
            s.spawn(|| vms.act("one", "start"));
            while fake.last("systemd-run").is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(fake.units.lock().unwrap().is_empty(), "it is under way");
            vms.cancel_start();
            let late = vms.act("two", "start").unwrap_err();
            assert!(late.contains("stopping"), "{late}");
            vms.array_stopping().unwrap();
            assert!(fake.units.lock().unwrap().is_empty(), "one runs on");
        });
        assert!(fake.units.lock().unwrap().is_empty());
        assert!(
            !fake
                .ran
                .lock()
                .unwrap()
                .iter()
                .any(|r| { r.starts_with("systemd-run") && r.contains("paritas-vm-two") })
        );
        // Refused, and going on: they start again.
        *fake.starts_in.lock().unwrap() = Duration::ZERO;
        vms.allow_start();
        vms.array_started(&mount);
        vms.act("two", "start").unwrap();
        vms.array_stopping().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The guest tools' disc is fetched once, checked, put in the CD drive
    /// and taken out; what a guest agent says is shown.
    #[cfg(unix)]
    #[test]
    fn guest_tools() {
        let root = std::env::temp_dir().join(format!("paritas-vm-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mount = root.join("mnt");
        std::fs::create_dir_all(mount.join("disk1")).unwrap();
        std::fs::create_dir_all(root.join("proc")).unwrap();
        std::fs::write(
            root.join("proc/meminfo"),
            "MemTotal: 8388608 kB\nMemAvailable: 8388608 kB\n",
        )
        .unwrap();
        let fake = Fake {
            root: root.clone(),
            ran: Arc::default(),
            units: Arc::default(),
            obeys: Arc::new(Mutex::new(true)),
            has: Arc::default(),
            brings: Arc::new(Mutex::new("something else".into())),
            locked: Arc::default(),
            agent: Arc::default(),
            starts_in: Arc::default(),
        };
        let vms = Arc::new(Vms::with_programs(
            Some(root.join("vms.json")),
            root.join("machines"),
            Box::new(fake.clone()),
        ));
        vms.set(Some(true), None).unwrap();
        vms.array_started(&mount);
        for (name, os) in [("office", GuestOs::Windows), ("web", GuestOs::Linux)] {
            let mut s = spec(name);
            s.os = os;
            vms.save(s, true).unwrap();
        }
        let machine = |n: usize| vms.info().machines[n].clone();
        let fetched = || {
            let wait = Instant::now();
            while vms.info().tools.fetching.is_some() && wait.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert!(
            vms.act("office", INSERT_TOOLS)
                .unwrap_err()
                .contains("not running")
        );
        for name in ["office", "web"] {
            vms.act(name, "start").unwrap();
        }
        assert!(
            vms.act("web", INSERT_TOOLS)
                .unwrap_err()
                .contains("qemu-guest-agent")
        );

        // Not what was expected: not used, and not kept.
        assert!(
            vms.act("office", INSERT_TOOLS)
                .unwrap()
                .contains("downloaded")
        );
        fetched();
        assert!(machine(0).error.unwrap().contains("not the disc expected"));
        assert!(!vms.info().tools.have && !machine(0).tools_disc);
        assert!(!mount.join("disk1/vms/.guest-tools").exists());

        // The array stops while it comes.
        *fake.brings.lock().unwrap() = "for ever".into();
        vms.act("office", INSERT_TOOLS).unwrap();
        while vms.info().tools.fetching != Some(50) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            vms.act("office", INSERT_TOOLS)
                .unwrap_err()
                .contains("already (50%)")
        );
        vms.array_stopping().unwrap();
        assert!(!mount.join("disk1/vms/.guest-tools").exists());

        // Fetched, put in, and taken out.
        *fake.brings.lock().unwrap() = "the disc".into();
        vms.array_started(&mount);
        vms.act("office", "start").unwrap();
        vms.act("office", INSERT_TOOLS).unwrap();
        fetched();
        let m = machine(0);
        assert!(m.tools_disc && m.error.is_none(), "{m:?}");
        assert!(vms.info().tools.have);
        vms.act("office", EJECT_TOOLS).unwrap();
        assert!(!machine(0).tools_disc);
        // The second time it is there already.
        let before = fake.last("download");
        fake.ran.lock().unwrap().clear();
        assert!(!before.is_empty());
        vms.act("office", INSERT_TOOLS).unwrap();
        assert!(fake.last("download").is_empty() && machine(0).tools_disc);
        *fake.locked.lock().unwrap() = true;
        assert!(
            vms.act("office", EJECT_TOOLS)
                .unwrap_err()
                .contains("eject it there")
        );

        // An agent answers, once it is asked again.
        assert_eq!(machine(0).guest, None);
        *fake.agent.lock().unwrap() = true;
        vms.state.lock().unwrap().asked.clear();
        let g = machine(0).guest.unwrap();
        assert_eq!(
            (g.agent.as_str(), g.system.as_deref()),
            ("10.0", Some("Debian"))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The monitor's protocol, against a pretend one.
    #[cfg(unix)]
    #[test]
    fn images_to_copy() {
        for (image, kind) in [
            ("/mnt/user/isos/haos_ova.qcow2", "qcow2"),
            ("/mnt/user/vms/Old Server.VMDK", "vmdk"),
            ("/mnt/disks/usb/a.img", "raw"),
        ] {
            assert_eq!(check_image(image), Ok(kind), "{image}");
        }
        for image in [
            "/etc/shadow",
            "/mnt/../etc/x.img",
            "x.qcow2",
            "/mnt/user/a.iso",
            "/mnt/user/haos_ova.qcow2.xz",
            "/mnt/user/a\".img",
            "/mnt/user/a\n.img",
        ] {
            assert!(check_image(image).is_err(), "{image}");
        }
        assert!(is_image("Debian.ISO") && is_image("a.vhdx") && !is_image("a.txt"));

        let whole = r#"{"virtual-size":34359738368,"format":"qcow2","format-specific":
            {"type":"qcow2","data":{"compat":"1.1"}}}"#;
        assert_eq!(image_size(whole), Ok(32 << 30));
        // Ones that would have another file of the server read.
        for bad in [
            r#"{"virtual-size":1024,"backing-filename":"/etc/shadow"}"#,
            r#"{"virtual-size":1024,"full-backing-filename":"/etc/shadow"}"#,
            r#"{"virtual-size":1024,"format-specific":{"data":{"data-file":"/dev/sda"}}}"#,
            r#"{"virtual-size":1024,"format-specific":{"data":{"extents":[{},{}]}}}"#,
            r#"{"virtual-size":0}"#,
            r#"{"virtual-size":1024,"encrypted":true}"#,
            "what",
        ] {
            assert!(image_size(bad).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn monitor() {
        use std::io::{BufRead, BufReader, Write};
        let path = std::env::temp_dir().join(format!("paritas-qmp-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(&s).lines();
            (&s).write_all(b"{\"QMP\":{}}\n").unwrap();
            assert!(lines.next().unwrap().unwrap().contains("qmp_capabilities"));
            (&s).write_all(b"{\"return\":{}}\n{\"event\":\"RESUME\"}\n")
                .unwrap();
            assert!(lines.next().unwrap().unwrap().contains("query-status"));
            (&s).write_all(b"{\"event\":\"X\"}\n{\"return\":{\"status\":\"paused\"}}\n")
                .unwrap();
        });
        let v = ask(&path, "query-status", true, Duration::from_secs(5)).unwrap();
        assert_eq!(v["status"], "paused");
        server.join().unwrap();
        assert!(ask(&path, "x", true, Duration::from_secs(1)).is_err());
        std::fs::remove_file(&path).unwrap();
    }
}
