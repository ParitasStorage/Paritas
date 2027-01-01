//! `paritas vm` and `paritas package`: virtual machines, and the optional
//! packages.

use crate::{CmdResult, ask_server, done};
use clap::{Args, Subcommand, ValueEnum};
use paritasd::control::{Request, Response};
use paritasd::vm_pci::{Choice as PciChoice, PciPick};
use paritasd::vm_usb::{UsbChoice, UsbPick};
use paritasd::vms::{GuestOs, VmNic, VmSpec, VmsInfo};

#[derive(Subcommand)]
pub enum VmCommand {
    /// Show whether machines can run, where their disks are, and each
    /// machine.
    List,
    /// Let machines run while the array is started.
    Enable {
        /// The data disk their disks go on: auto (the one with the most
        /// free space; the default), one such as disk2, or a pool, pool:NAME.
        #[arg(long, value_name = "WHERE")]
        on: Option<String>,
    },
    /// Shut every machine down, and no longer let them run.
    Disable,
    /// Make a machine.
    Create {
        /// Its name: lowercase letters, digits, - and _.
        name: String,
        #[command(flatten)]
        with: Hardware,
    },
    /// Change a machine that is off; what is not given stays.
    Set {
        /// The machine.
        name: String,
        #[command(flatten)]
        with: Hardware,
    },
    /// Start it.
    Start {
        /// The machine.
        name: String,
    },
    /// Shut it down, as its power button would.
    Shutdown {
        /// The machine.
        name: String,
    },
    /// Cut its power: what it had not written is lost.
    ForceOff {
        /// The machine.
        name: String,
    },
    /// Press its reset button.
    Reset {
        /// The machine.
        name: String,
    },
    /// Stop it where it is, keeping its memory.
    Pause {
        /// The machine.
        name: String,
    },
    /// Go on after a pause.
    Resume {
        /// The machine.
        name: String,
    },
    /// Install the guest tools, through which the server knows a machine's
    /// addresses and shuts it down: says how on Linux and BSD; puts their
    /// disc in the CD drive of one that runs Windows.
    Tools {
        /// The machine.
        name: String,
        /// Take the disc out again.
        #[arg(long)]
        eject: bool,
    },
    /// List the USB devices machines can be given.
    Usb,
    /// List the PCI devices (graphics and network cards), and which of them
    /// machines can be given.
    Pci,
    /// Remove it; its disk is kept.
    Remove {
        /// The machine.
        name: String,
        /// Delete its disk too.
        #[arg(long)]
        delete_disk: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Os {
    Linux,
    Windows,
}

#[derive(Args)]
pub struct Hardware {
    /// What it runs (linux: anything with virtio drivers).
    #[arg(long, value_enum)]
    os: Option<Os>,
    /// Processors (2).
    #[arg(long)]
    cpus: Option<u32>,
    /// Memory, in MiB (2048).
    #[arg(long, value_name = "MIB")]
    memory: Option<u64>,
    /// Its disk's size, in GiB (32); it takes space as it is filled. 0 for
    /// none.
    #[arg(long, value_name = "GIB")]
    disk: Option<u64>,
    /// For a new machine: copy its disk from this image, by full path
    /// (.qcow2, .vmdk, .vdi, .vhdx, .vhd, .img, .raw), or template:haos: Home
    /// Assistant's newest image, downloaded. An image of yours stays as it
    /// is.
    #[arg(long, value_name = "FILE")]
    image: Option<String>,
    /// An image for its CD drive, by full path; "none" takes it out.
    #[arg(long, value_name = "FILE")]
    iso: Option<String>,
    /// Start it with a BIOS (true) rather than UEFI (false, the default).
    #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
    bios: Option<bool>,
    /// Give it Secure Boot and a TPM 2.0, which Windows 11 asks for (true),
    /// or not (false, the default). With UEFI only.
    #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
    secure: Option<bool>,
    /// A network card: lan (the local network; the default) or private (one
    /// behind the server), then, after commas, any of interface=NAME (the
    /// server's to go through), vlan=ID, trunk (every VLAN, tagged),
    /// model=virtio|intel and mac=ADDRESS. Repeat for more: those given
    /// replace the ones it had. "none" for no card.
    #[arg(long, value_name = "CARD")]
    network: Vec<String>,
    /// Give it a USB device of the server's while it runs, by what `paritas
    /// vm usb` lists: vendor:product, serial number or port. Repeat for
    /// more: those given replace the ones it had. "none" takes them away.
    #[arg(long, value_name = "DEVICE")]
    usb: Vec<String>,
    /// Give it a PCI device of the server's while it runs, with its IOMMU
    /// group, by the address `paritas vm pci` lists: 01:00.0. Repeat for
    /// more: those given replace the ones it had. "none" takes them away.
    #[arg(long, value_name = "ADDRESS")]
    pci: Vec<String>,
    /// Start it with the array (false).
    #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
    autostart: Option<bool>,
}

impl Hardware {
    /// `spec` with what was given changed; `usb` and `pci` are the devices
    /// there are.
    fn over(
        self,
        mut spec: VmSpec,
        usb: &[UsbChoice],
        pci: &[PciChoice],
    ) -> Result<VmSpec, String> {
        if !self.pci.is_empty() {
            let given = self.pci.iter().filter(|w| *w != "none");
            spec.pci = given
                .map(|words| pick_pci(words, pci))
                .collect::<Result<_, _>>()?;
        }
        if !self.usb.is_empty() {
            let given = self.usb.iter().filter(|w| *w != "none");
            spec.usb = given
                .map(|words| pick(words, usb))
                .collect::<Result<_, _>>()?;
        }
        if let Some(os) = self.os {
            spec.os = match os {
                Os::Linux => GuestOs::Linux,
                Os::Windows => GuestOs::Windows,
            };
        }
        if !self.network.is_empty() {
            let given = self.network.iter().filter(|w| *w != "none");
            spec.nics = given
                .map(|words| VmNic::parse(words))
                .collect::<Result<_, _>>()?;
        }
        spec.cpus = self.cpus.unwrap_or(spec.cpus);
        spec.memory_mib = self.memory.unwrap_or(spec.memory_mib);
        spec.disk_gib = self.disk.unwrap_or(spec.disk_gib);
        spec.uefi = self.bios.map_or(spec.uefi, |b| !b);
        spec.secure = self.secure.unwrap_or(spec.secure);
        spec.autostart = self.autostart.unwrap_or(spec.autostart);
        spec.image = self.image;
        if let Some(iso) = self.iso {
            spec.iso = Some(iso).filter(|i| i != "none");
        }
        Ok(spec)
    }
}

/// The device `words` means: by its ID, serial number or port.
fn pick(words: &str, usb: &[UsbChoice]) -> Result<UsbPick, String> {
    let found: Vec<&UsbChoice> = usb
        .iter()
        .filter(|c| {
            c.pick.id.eq_ignore_ascii_case(words)
                || c.pick.serial.as_deref() == Some(words)
                || c.at == words
        })
        .collect();
    match found[..] {
        [one] => Ok(one.pick.clone()),
        [] => Err(format!(
            "there is no USB device {words} that a machine can have: `paritas vm usb` lists them"
        )),
        _ => Err(format!(
            "{words} is more than one device: give its serial number or port"
        )),
    }
}

/// The PCI device at address `words`, if a machine can have it.
fn pick_pci(words: &str, pci: &[PciChoice]) -> Result<PciPick, String> {
    let slot = paritasd::vm_pci::full_slot(words);
    let found = pci.iter().find(|c| Some(&c.pick.slot) == slot.as_ref());
    match found {
        None => Err(format!(
            "there is no PCI device {words} to choose: `paritas vm pci` lists them"
        )),
        Some(PciChoice {
            refused: Some(why),
            pick,
            ..
        }) => Err(format!("{} stays with the server: {why}", pick.name)),
        Some(c) => Ok(c.pick.clone()),
    }
}

const NOT_RUNNING: &str = "paritas serve is not running";

pub fn ask(req: Request) -> Result<Response, Box<dyn std::error::Error>> {
    ask_server(&req)?.ok_or_else(|| NOT_RUNNING.into())
}

fn vms() -> Result<VmsInfo, Box<dyn std::error::Error>> {
    match ask(Request::Vms)? {
        Response::Vms(info) => Ok(*info),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

/// `paritas vm`.
pub fn vm_cmd(action: VmCommand) -> CmdResult {
    let act = |name: String, action: &str| {
        done(ask(Request::VmAction {
            name,
            action: action.into(),
        })?)
    };
    match action {
        VmCommand::List => {
            print_vms(&vms()?);
            Ok(())
        }
        VmCommand::Enable { on } => done(ask(Request::SetVms {
            enabled: Some(true),
            location: on,
        })?),
        VmCommand::Disable => done(ask(Request::SetVms {
            enabled: Some(false),
            location: None,
        })?),
        VmCommand::Create { name, with } => {
            let new = VmSpec {
                name,
                cpus: 2,
                memory_mib: 2048,
                disk_gib: 32,
                uefi: true,
                nics: vec![VmNic::default()],
                ..VmSpec::default()
            };
            let all = vms()?;
            let spec = with.over(new, &all.usb, &all.pci_devices)?;
            done(ask(Request::SaveVm { spec, new: true })?)
        }
        VmCommand::Set { name, with } => {
            let all = vms()?;
            let now = all
                .machines
                .into_iter()
                .find(|m| m.config.spec.name == name)
                .ok_or_else(|| format!("there is no virtual machine {name}"))?;
            let spec = with.over(now.config.spec, &all.usb, &all.pci_devices)?;
            done(ask(Request::SaveVm { spec, new: false })?)
        }
        VmCommand::Usb => {
            let usb = vms()?.usb;
            if usb.is_empty() {
                println!("no USB device that a machine can have (hubs and storage never are)");
            }
            for c in usb {
                let serial = c
                    .pick
                    .serial
                    .map_or(String::new(), |s| format!(", serial {s}"));
                println!("{}  {} at {}{serial}", c.pick.id, c.pick.name, c.at);
            }
            Ok(())
        }
        VmCommand::Pci => {
            let info = vms()?;
            if let Some(why) = info.pci_unavailable {
                println!("machines can be given no PCI devices: {why}");
            }
            for c in info.pci_devices {
                println!("{}  {} ({})", c.pick.slot, c.pick.name, c.pick.id);
                for w in &c.with {
                    println!("              with {w}");
                }
                if let Some(n) = &c.note {
                    println!("              {n}");
                }
                if let Some(why) = &c.refused {
                    println!("              stays with the server: {why}");
                }
            }
            Ok(())
        }
        VmCommand::Tools { name, eject } => {
            if eject {
                return act(name, paritasd::vms::EJECT_TOOLS);
            }
            let all = vms()?;
            let m = all
                .machines
                .iter()
                .find(|m| m.config.spec.name == name)
                .ok_or_else(|| format!("there is no virtual machine {name}"))?;
            if let Some(g) = &m.guest {
                println!("{name} has them: {}", guest_words(g));
                return Ok(());
            }
            if m.config.spec.os == GuestOs::Windows {
                return act(name, paritasd::vms::INSERT_TOOLS);
            }
            println!("Run this in {name}:");
            for c in &all.tools.commands {
                println!("\n{}\n  {}", c.system, c.line());
            }
            Ok(())
        }
        VmCommand::Start { name } => act(name, "start"),
        VmCommand::Shutdown { name } => act(name, "shutdown"),
        VmCommand::ForceOff { name } => act(name, "force-off"),
        VmCommand::Reset { name } => act(name, "reset"),
        VmCommand::Pause { name } => act(name, "pause"),
        VmCommand::Resume { name } => act(name, "resume"),
        VmCommand::Remove { name, delete_disk } => done(ask(Request::RemoveVm {
            name,
            disk: delete_disk,
        })?),
    }
}

fn guest_words(g: &paritasd::vm_tools::Guest) -> String {
    let system = g.system.as_ref().map(|s| format!(", {s}"));
    format!("version {}{}", g.agent, system.unwrap_or_default())
}

fn print_vms(info: &VmsInfo) {
    if let Some(why) = &info.unavailable {
        println!("machines   {why}");
        return;
    }
    let state = match (info.enabled, info.ready) {
        (false, _) => "off",
        (true, true) => "on",
        (true, false) => "on: they start with the array",
    };
    println!("machines   {state}");
    let disk = match (info.location.as_str(), &info.disk) {
        ("auto", Some(d)) => format!("auto: {d}"),
        ("auto", None) => "auto: the data disk with the most free space, chosen when on".into(),
        (_, Some(d)) => d.clone(),
        (other, None) => other.into(),
    };
    println!("disks on   {disk}");
    if !info.accelerated {
        println!("slow       no hardware virtualization: turn it on in the BIOS");
    }
    if let Some(p) = &info.private {
        println!("private    {} (the server is {})", p.subnet, p.gateway);
    }
    if let Some(percent) = info.tools.fetching {
        println!("fetching   the guest tools for Windows, {percent}%");
    }
    if let Some(e) = &info.error {
        println!("error      {e}");
    }
    if info.machines.is_empty() {
        println!("no machines (make one with paritas vm create NAME)");
    }
    let used = if info.machines.iter().any(|m| m.state != "stopped") {
        crate::containers::usage().machines
    } else {
        Default::default()
    };
    for m in &info.machines {
        let s = &m.config.spec;
        let addresses: Vec<&str> = m.addresses.iter().map(|a| a.address.as_str()).collect();
        println!(
            "{}: {}, {} processor(s), {} MiB, {} GiB disk{}{}{}",
            s.name,
            m.busy.as_deref().unwrap_or(&m.state),
            s.cpus,
            s.memory_mib,
            s.disk_gib,
            if s.autostart {
                ", starts with the array"
            } else {
                ""
            },
            if addresses.is_empty() { "" } else { ", at " },
            addresses.join(", ")
        );
        for (n, nic) in s.nics.iter().enumerate() {
            let through = m.through.get(n).filter(|t| !t.is_empty());
            println!(
                "  network card {}: {}, {}{}",
                n + 1,
                nic.words(),
                nic.mac,
                through
                    .map(|t| format!(", now through {t}"))
                    .unwrap_or_default()
            );
        }
        if let Some(g) = &m.guest {
            println!("  guest tools: {}", guest_words(g));
        }
        if m.tools_disc {
            println!("  the guest tools' disc is in its CD drive");
        }
        let takes = used.get(&s.name).map(crate::containers::use_words);
        if let Some(words) = takes.filter(|w| !w.is_empty()) {
            println!("  uses {words}");
        }
        if let Some(e) = &m.error {
            println!("  failed: {e}");
        }
    }
}

#[derive(Subcommand)]
pub enum PackageCommand {
    /// List the packages there are, and which are installed.
    List,
    /// Install a package.
    Install {
        /// The package.
        name: String,
    },
    /// Remove a package; what it kept is left.
    Remove {
        /// The package.
        name: String,
    },
}

/// `paritas package`.
pub fn package_cmd(action: PackageCommand) -> CmdResult {
    match action {
        PackageCommand::Install { name } => done(ask(Request::InstallPackage { name })?),
        PackageCommand::Remove { name } => done(ask(Request::RemovePackage { name })?),
        PackageCommand::List => {
            let info = match ask(Request::Packages)? {
                Response::Packages(info) => info,
                Response::Error(e) => return Err(e.into()),
                _ => return Err("unexpected answer from paritas serve".into()),
            };
            if let Some(why) = info.unavailable {
                println!("{why}");
                return Ok(());
            }
            for p in &info.packages {
                println!(
                    "{:<12} {:<20} {}",
                    p.package.name,
                    p.package.version,
                    match (p.installed, p.active) {
                        (true, true) => "installed",
                        (true, false) => "installed, but not in use",
                        (false, _) => "not installed",
                    }
                );
                println!("  {}", p.package.summary);
            }
            for name in &info.missing {
                println!("{name:<12} installed, but not in this version of Paritas");
            }
            if let Some(e) = &info.error {
                println!("error: {e}");
            }
            Ok(())
        }
    }
}

/// On the Paritas OS, machines and packages are managed; elsewhere, by the
/// system's own tools.
#[cfg(target_os = "linux")]
pub fn managed() -> bool {
    std::path::Path::new(paritasd::system::RELEASE).exists()
}

/// The virtual machines, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_vms() -> paritasd::vms::Vms {
    use paritasd::vms::{DEFAULT_CONFIG, DEFAULT_MACHINES, Vms};
    Vms::new(
        managed().then(|| DEFAULT_CONFIG.into()),
        DEFAULT_MACHINES.into(),
    )
}

/// The optional packages, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_packages() -> paritasd::packages::Packages {
    use paritasd::packages::{DEFAULT_CONFIG, Packages};
    Packages::new(managed().then(|| DEFAULT_CONFIG.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_devices_by_their_words() {
        let choice = |serial: Option<&str>, at: &str| UsbChoice {
            pick: UsbPick {
                id: "10c4:ea60".into(),
                serial: serial.map(str::to_string),
                ..UsbPick::default()
            },
            at: at.into(),
            drivers: Vec::new(),
        };
        let all = [choice(Some("A1"), "1-1"), choice(None, "1-2")];
        assert_eq!(pick("A1", &all).unwrap(), all[0].pick);
        assert_eq!(pick("1-2", &all).unwrap(), all[1].pick);
        assert_eq!(pick("10C4:EA60", &all[1..]).unwrap(), all[1].pick);
        assert!(pick("10c4:ea60", &all).unwrap_err().contains("more than"));
        assert!(pick("1-9", &all).is_err());
    }
}
