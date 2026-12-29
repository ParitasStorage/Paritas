//! The demo's hardware: a small four-bay server with an extra SATA card,
//! two NVMe drives, the boot stick and a USB disk, and the kernel's
//! messages of its boot (one disk with read errors, as the demo's disk 4).

use paritasd::diagnostics::Local;
use paritasd::hardware::{
    Hardware, KernelLog, KernelMessage, Overview, PciDevice, Sensor, UsbDevice,
};
use paritasd::topology::{Drive, Kind, Part, Topology};
use std::path::PathBuf;

/// When the demo's system started: an hour and a bit before the demo's
/// clock.
const UPTIME: u64 = 3 * 3600 + 25 * 60;

fn pci(
    slot: &str,
    class: &str,
    class_id: &str,
    vendor: &str,
    device: &str,
    id: &str,
    driver: Option<&str>,
) -> PciDevice {
    PciDevice {
        slot: slot.into(),
        class: class.into(),
        class_id: class_id.into(),
        vendor: vendor.into(),
        device: device.into(),
        id: id.into(),
        subsystem: None,
        revision: None,
        driver: driver.map(Into::into),
        modules: driver
            .map(|d| vec![d.replace('-', "_")])
            .unwrap_or_default(),
    }
}

#[allow(clippy::too_many_arguments)]
fn usb(
    port: &str,
    bus: u32,
    device: u32,
    id: &str,
    vendor: Option<&str>,
    product: &str,
    speed: f64,
    class: &str,
    drivers: &[&str],
) -> UsbDevice {
    UsbDevice {
        port: port.into(),
        bus,
        device,
        id: id.into(),
        vendor: vendor.map(Into::into),
        product: Some(product.into()),
        speed: Some(speed),
        version: Some(if speed >= 5000.0 { "3.20" } else { "2.00" }.into()),
        class: Some(class.into()),
        storage: class == "Mass storage",
        serial: None,
        drivers: drivers.iter().map(|d| (*d).to_owned()).collect(),
    }
}

/// The demo's Zigbee stick, which its Home Assistant has.
fn zigbee() -> UsbDevice {
    UsbDevice {
        serial: Some("0001".into()),
        ..usb(
            "1-6",
            1,
            6,
            "10c4:ea60",
            Some("Silicon Labs"),
            "CP2102N USB to UART Bridge Controller",
            12.0,
            "Vendor specific",
            &["cp210x"],
        )
    }
}

/// The files in use in the demo.
pub fn open_files() -> paritasd::open_files::OpenFiles {
    use paritasd::open_files::{Kind, OpenFile, OpenFiles, User};
    let user = |kind, name: &str, from: Option<&str>, pid| User {
        kind,
        name: name.into(),
        from: from.map(str::to_owned),
        pids: vec![pid],
    };
    let file = |share: Option<&str>, name: &str, place: &str, mib: u64, user| OpenFile {
        path: match share {
            Some(share) => PathBuf::from(format!("/mnt/user/{share}/{name}")),
            None => name.into(),
        },
        share: share.map(str::to_owned),
        name: name.into(),
        places: vec![place.into()],
        bytes: Some(mib << 20),
        users: vec![user],
        ..OpenFile::default()
    };
    let alice = || user(Kind::Smb, "alice", Some("192.168.1.42"), 1204);
    let mut machine = file(
        None,
        "/mnt/cache/vms/homeassistant/disk.qcow2",
        "cache",
        14_336,
        user(Kind::Machine, "homeassistant", None, 2310),
    );
    machine.writing = true;
    let mut folder = file(Some("media"), "kids", "disk 1", 0, alice());
    (folder.folder, folder.bytes) = (true, None);
    OpenFiles {
        files: vec![
            machine,
            folder,
            file(Some("media"), "kids/birthday.mp4", "disk 1", 1_840, alice()),
            file(
                Some("media"),
                "movies/Big Buck Bunny (2008).mkv",
                "disk 2",
                691,
                user(Kind::Container, "media-jellyfin-1", None, 3127),
            ),
        ],
        left_out: 0,
    }
}

/// What the demo's disks are attached to: `disks` with their sizes and models.
/// A SAS card with two shelves, one behind the other, and what the board has.
pub fn drives(disks: Vec<(PathBuf, u64, Option<String>)>) -> Topology {
    let part = |id: &str, parent: Option<&str>, kind, name: &str, about: &str| Part {
        id: id.into(),
        parent: parent.map(str::to_owned),
        kind,
        name: name.into(),
        about: Some(about.into()),
        link: None,
        at: None,
    };
    let (board, card, sas) = ("0000:00:17.0", "0000:03:00.0", "0000:01:00.0");
    let (usb, front, rear) = ("0000:00:14.0", "expander-0:0", "expander-0:1");
    let parts = vec![
        Part {
            at: Some("00:17.0".into()),
            ..part(
                board,
                None,
                Kind::Controller,
                "Alder Lake-N SATA AHCI Controller",
                "SATA controller, Intel Corporation",
            )
        },
        Part {
            at: Some("01:00.0".into()),
            ..part(
                sas,
                None,
                Kind::Controller,
                "SAS9211-8i",
                "Serial Attached SCSI controller, SAS2008",
            )
        },
        Part {
            link: Some("4 × 6 Gbit/s".into()),
            ..part(
                front,
                Some(sas),
                Kind::Expander,
                "Front Shelf 12-Bay",
                "Demo Systems",
            )
        },
        Part {
            link: Some("4 × 6 Gbit/s".into()),
            ..part(
                rear,
                Some(front),
                Kind::Expander,
                "Rear Shelf 12-Bay",
                "Demo Systems",
            )
        },
        Part {
            at: Some("03:00.0".into()),
            ..part(
                card,
                None,
                Kind::Controller,
                "ASM1166 Serial ATA Controller",
                "SATA controller, ASMedia Technology Inc.",
            )
        },
        part(
            "pcie",
            None,
            Kind::Controller,
            "PCI Express",
            "Each NVMe disk has its own controller",
        ),
        Part {
            at: Some("00:14.0".into()),
            ..part(
                usb,
                None,
                Kind::Controller,
                "Alder Lake-N PCH USB 3.2 xHCI Host Controller",
                "USB controller, Intel Corporation",
            )
        },
        Part {
            link: Some(paritasd::hardware::usb_speed(480.0)),
            at: Some("1-2".into()),
            ..part("1-2", Some(usb), Kind::Hub, "USB2.0 Hub", "Demo Systems")
        },
    ];
    // Where each is plugged: the part, and the bay.
    let place = |disk: &str| match disk {
        "sda" | "sdh" | "sde" => (board, None),
        "sdb" => (front, Some(0)),
        "sdc" => (front, Some(1)),
        "sdd" => (front, Some(2)),
        "sdf" => (rear, Some(0)),
        "sdg" => (rear, Some(1)),
        "sdn" => (rear, Some(5)),
        "sdl" => ("1-2", None),
        "sdm" => (usb, None),
        d if d.starts_with("nvme") => ("pcie", None),
        _ => (card, None),
    };
    let drive = |(disk, bytes, model): (PathBuf, u64, Option<String>)| {
        let name = disk.file_name()?.to_str()?.to_owned();
        let (parent, bay) = place(&name);
        let link = match parent {
            "pcie" => "PCIe 4.0 ×4".into(),
            p if p == usb || p == "1-2" => paritasd::hardware::usb_speed(480.0),
            _ => "6 Gbit/s".into(),
        };
        Some(Drive {
            parent: parent.into(),
            link: Some(link),
            bay,
            bytes,
            model,
            serial: None,
            boot: name == "sdm",
            disk,
        })
    };
    let mut drives: Vec<Drive> = disks.into_iter().filter_map(drive).collect();
    drives.sort_by(|a, b| a.disk.cmp(&b.disk));
    drives.dedup_by(|a, b| a.disk == b.disk);
    Topology { parts, drives }
}

/// The demo's hardware.
pub fn hardware() -> Hardware {
    let intel = "Intel Corporation";
    Hardware {
        overview: Overview {
            kernel: Some("6.12.57+deb13-amd64".into()),
            architecture: "x86_64".into(),
            firmware: Some("UEFI".into()),
            uptime: Some(UPTIME),
            cpu: Some("Intel(R) N100".into()),
            cores: Some(4),
            threads: Some(4),
            memory: Some(16_458_772_480),
            memory_available: Some(12_884_901_888),
            system: Some("Demo Systems NAS-4".into()),
            board: Some("Demo Systems N100-ITX".into()),
            bios: Some("American Megatrends International, LLC. 1.07 (03/14/2025)".into()),
            sensors: vec![
                Sensor {
                    chip: "coretemp".into(),
                    label: "Package id 0".into(),
                    kind: "temperature".into(),
                    value: 47.0,
                },
                Sensor {
                    chip: "coretemp".into(),
                    label: "Core 0".into(),
                    kind: "temperature".into(),
                    value: 45.0,
                },
                Sensor {
                    chip: "nvme".into(),
                    label: "Composite".into(),
                    kind: "temperature".into(),
                    value: 41.85,
                },
                Sensor {
                    chip: "it8613".into(),
                    label: "fan1".into(),
                    kind: "fan".into(),
                    value: 1024.0,
                },
                Sensor {
                    chip: "it8613".into(),
                    label: "in0".into(),
                    kind: "voltage".into(),
                    value: 1.212,
                },
            ],
        },
        pci: vec![
            pci(
                "00:00.0",
                "Host bridge",
                "0600",
                intel,
                "Alder Lake-N Processor Host Bridge/DRAM Registers",
                "8086:461c",
                None,
            ),
            pci(
                "00:02.0",
                "VGA compatible controller",
                "0300",
                intel,
                "Alder Lake-N [Intel Graphics]",
                "8086:46d1",
                Some("i915"),
            ),
            pci(
                "00:0d.0",
                "USB controller",
                "0c03",
                intel,
                "Alder Lake-N Thunderbolt 4 USB Controller",
                "8086:464e",
                Some("xhci_hcd"),
            ),
            pci(
                "00:14.0",
                "USB controller",
                "0c03",
                intel,
                "Alder Lake-N PCH USB 3.2 xHCI Host Controller",
                "8086:54ed",
                Some("xhci_hcd"),
            ),
            pci(
                "00:16.0",
                "Communication controller",
                "0780",
                intel,
                "Alder Lake-N PCH HECI Controller",
                "8086:54e0",
                Some("mei_me"),
            ),
            pci(
                "00:17.0",
                "SATA controller",
                "0106",
                intel,
                "Alder Lake-N SATA AHCI Controller",
                "8086:54d3",
                Some("ahci"),
            ),
            pci(
                "00:1f.3",
                "Audio device",
                "0403",
                intel,
                "Alder Lake-N PCH High Definition Audio Controller",
                "8086:54c8",
                Some("snd_hda_intel"),
            ),
            pci(
                "00:1f.4",
                "SMBus",
                "0c05",
                intel,
                "Alder Lake-N SMBus",
                "8086:54a3",
                Some("i801_smbus"),
            ),
            pci(
                "01:00.0",
                "Non-Volatile memory controller",
                "0108",
                "Samsung Electronics Co Ltd",
                "NVMe SSD Controller PM9A1/PM9A3/980PRO",
                "144d:a80a",
                Some("nvme"),
            ),
            pci(
                "02:00.0",
                "Non-Volatile memory controller",
                "0108",
                "Samsung Electronics Co Ltd",
                "NVMe SSD Controller PM9A1/PM9A3/980PRO",
                "144d:a80a",
                Some("nvme"),
            ),
            pci(
                "03:00.0",
                "SATA controller",
                "0106",
                "ASMedia Technology Inc.",
                "ASM1166 Serial ATA Controller",
                "1b21:1166",
                Some("ahci"),
            ),
            pci(
                "04:00.0",
                "Ethernet controller",
                "0200",
                "Realtek Semiconductor Co., Ltd.",
                "RTL8125 2.5GbE Controller",
                "10ec:8125",
                Some("r8169"),
            ),
            pci(
                "05:00.0",
                "Ethernet controller",
                "0200",
                "Realtek Semiconductor Co., Ltd.",
                "RTL8125 2.5GbE Controller",
                "10ec:8125",
                None,
            ),
        ],
        usb: vec![
            zigbee(),
            usb(
                "usb1",
                1,
                1,
                "1d6b:0002",
                Some("Linux 6.12.57+deb13-amd64 xhci-hcd"),
                "xHCI Host Controller",
                480.0,
                "Hub",
                &["hub"],
            ),
            usb(
                "1-3",
                1,
                2,
                "0781:5583",
                Some("SanDisk"),
                "Ultra Fit",
                480.0,
                "Mass storage",
                &["usb-storage"],
            ),
            usb(
                "1-4",
                1,
                3,
                "051d:0002",
                Some("American Power Conversion"),
                "Back-UPS ES 700 FW:871.O2 .I USB FW:O2",
                12.0,
                "Human interface (keyboard, mouse)",
                &["usbhid"],
            ),
            usb(
                "usb2",
                2,
                1,
                "1d6b:0003",
                Some("Linux 6.12.57+deb13-amd64 xhci-hcd"),
                "xHCI Host Controller",
                10000.0,
                "Hub",
                &["hub"],
            ),
            usb(
                "2-2",
                2,
                2,
                "152d:0578",
                Some("JMicron"),
                "USB to ATA/ATAPI Bridge",
                5000.0,
                "Mass storage",
                &["uas"],
            ),
        ],
        errors: Vec::new(),
        without_driver: Vec::new(),
    }
}

fn message(seq: u64, level: u8, time: f64, text: &str) -> KernelMessage {
    KernelMessage {
        seq,
        level,
        time,
        text: text.into(),
    }
}

/// The demo's kernel messages, with the demo's clock.
pub fn kernel_log(now: u64) -> KernelLog {
    let lines: &[(u8, f64, &str)] = &[
        (
            5,
            0.0,
            "Linux version 6.12.57+deb13-amd64 (x86_64-linux-gnu-gcc-14 (Debian 14.2.0-19) 14.2.0) #1 SMP PREEMPT_DYNAMIC Debian 6.12.57-1",
        ),
        (
            6,
            0.0,
            "Command line: BOOT_IMAGE=/paritas/vmlinuz boot=live toram",
        ),
        (
            6,
            0.0,
            "DMI: Demo Systems NAS-4/N100-ITX, BIOS 1.07 03/14/2025",
        ),
        (6, 0.0, "Memory: 15892340K/16073516K available"),
        (
            6,
            0.1,
            "smpboot: CPU0: Intel(R) N100 (family: 0x6, model: 0xbe, stepping: 0x0)",
        ),
        (6, 0.5, "efi: EFI v2.8 by American Megatrends"),
        (6, 0.6, "secureboot: Secure boot disabled"),
        (4, 0.7, "x86/cpu: SGX disabled or unsupported by BIOS."),
        (
            6,
            1.2,
            "ahci 0000:00:17.0: AHCI vers 0001.0301, 32 command slots, 6 Gbps, SATA mode",
        ),
        (
            6,
            1.3,
            "ahci 0000:03:00.0: AHCI vers 0001.0301, 32 command slots, 6 Gbps, SATA mode",
        ),
        (6, 1.4, "nvme nvme0: 4/0/0 default/read/poll queues"),
        (6, 1.4, "nvme nvme1: 4/0/0 default/read/poll queues"),
        (
            6,
            1.6,
            "r8169 0000:04:00.0 eth0: RTL8125B, 10:ff:e0:12:34:56, XID 641, IRQ 135",
        ),
        (
            6,
            1.9,
            "usb 1-3: new high-speed USB device number 2 using xhci_hcd",
        ),
        (
            6,
            2.0,
            "usb 1-3: New USB device found, idVendor=0781, idProduct=5583, bcdDevice= 1.00",
        ),
        (6, 2.0, "usb 1-3: Product: Ultra Fit"),
        (6, 2.0, "usb 1-3: SerialNumber: 4C530001230915117283"),
        (
            6,
            2.1,
            "usb-storage 1-3:1.0: USB Mass Storage device detected",
        ),
        (
            6,
            2.3,
            "usb 2-2: new SuperSpeed USB device number 2 using xhci_hcd",
        ),
        (
            6,
            2.4,
            "usb 2-2: New USB device found, idVendor=152d, idProduct=0578, bcdDevice= 2.14",
        ),
        (6, 2.4, "usb 2-2: SerialNumber: 0000000000000F21"),
        (6, 2.5, "scsi host3: uas"),
        (
            6,
            2.9,
            "ata1: SATA link up 6.0 Gbps (SStatus 133 SControl 300)",
        ),
        (
            6,
            2.9,
            "ata2: SATA link up 6.0 Gbps (SStatus 133 SControl 300)",
        ),
        (
            4,
            3.4,
            "ata5: link is slow to respond, please be patient (ready=0)",
        ),
        (
            6,
            7.9,
            "ata5: SATA link up 3.0 Gbps (SStatus 123 SControl 300)",
        ),
        (
            5,
            8.2,
            "sd 4:0:0:0: [sde] 7814037168 512-byte logical blocks: (4.00 TB/3.64 TiB)",
        ),
        (
            6,
            9.0,
            "hid-generic 0003:051D:0002.0001: hiddev0,hidraw0: USB HID v1.00 Device [American Power Conversion Back-UPS ES 700] on usb-0000:00:14.0-4/input0",
        ),
        (
            6,
            12.1,
            "XFS (dm-0): Mounting V5 Filesystem 1d0c4ab2-6a33-4b0e-9e25-0d5a1c7b8f31",
        ),
        (
            6,
            12.6,
            "BTRFS info (device dm-1): first mount of filesystem 5e7f1c2a-0d3b-4c8e-a1f2-3b4c5d6e7f80",
        ),
        (
            6,
            14.0,
            "r8169 0000:04:00.0 enp4s0: Link is Up - 2.5Gbps/Full - flow control rx/tx",
        ),
        (
            3,
            9440.2,
            "ata4.00: exception Emask 0x0 SAct 0x10000 SErr 0x0 action 0x0",
        ),
        (3, 9440.2, "ata4.00: failed command: READ FPDMA QUEUED"),
        (3, 9440.3, "ata4.00: error: { UNC }"),
        (
            3,
            9440.4,
            "I/O error, dev sdd, sector 1953525160 op 0x0:(READ) flags 0x0 phys_seg 1 prio class 2",
        ),
        (
            4,
            9441.0,
            "paritas: disk 4: read error at sector 1953525160 corrected from parity",
        ),
        (
            6,
            11800.0,
            "docker0: port 1(veth3a1f2c4) entered forwarding state",
        ),
    ];
    KernelLog {
        boot_time: now.saturating_sub(UPTIME),
        messages: lines
            .iter()
            .enumerate()
            .map(|(i, (level, time, text))| message(i as u64 + 1, *level, *time, text))
            .collect(),
    }
}

/// What the diagnostics report reads on the demo's system.
pub fn local(now: u64, hostname: &str, log: &str) -> Local {
    Local {
        hostname: Some(hostname.to_owned()),
        os: Some("Debian GNU/Linux 13 (trixie)".into()),
        paritas_os: Some("0.1.0".into()),
        hardware: hardware(),
        kernel: Ok(kernel_log(now)),
        folders: Vec::new(),
        sections: vec![
            (
                "Services".into(),
                "paritas: active\nparitas-web: active\nparitas-flash: active\nsmbd: active\nnmbd: active\n\
                 nfs-server: active\navahi-daemon: active\nssh: active\nsystemd-networkd: active\n\
                 systemd-timesyncd: active\ndocker: active\ncontainerd: active\n\nFailed units: none"
                    .into(),
            ),
            (
                "Block devices".into(),
                "NAME          SIZE TYPE TRAN   ROTA RO FSTYPE MOUNTPOINT MODEL\n\
                 sda           7.3T disk sata      1  0               WDC WD80EFZZ\n\
                 sdb          14.3G disk usb       1  0               Ultra Fit\n\
                 └─sdb1       14.3G part           1  0 vfat   /boot\n\
                 sdc           7.3T disk sata      1  0               WDC WD80EFZZ\n\
                 sdd           3.6T disk sata      1  0               ST4000VN006\n\
                 sde           3.6T disk usb       1  0               Demo HDD 4TB\n\
                 nvme0n1     931.5G disk nvme      0  0               Demo SSD 1TB\n\
                 nvme1n1     465.8G disk nvme      0  0               Demo SSD 500GB\n\
                 └─nvme1n1p1 465.8G part nvme      0  0 xfs    /mnt/cache"
                    .into(),
            ),
            ("Paritas's log (this boot, the last 400 lines)".into(), log.to_owned()),
            (
                "Warnings and errors in the system log (this boot, the last 300)".into(),
                "2026-12-17T10:37:21+0000 kernel: I/O error, dev sdd, sector 1953525160 op 0x0:(READ)\n\
                 2026-12-17T10:37:22+0000 paritas[812]: disk 4: read error at sector 1953525160 corrected from parity\n\
                 2026-12-17T10:40:02+0000 smbd[1204]: alice from 192.168.1.42 could not open media/kids/birthday.mp4: NT_STATUS_ACCESS_DENIED"
                    .into(),
            ),
            ("Logs kept on the stick".into(), "2026-12-16-090000.log.gz (48211 bytes)".into()),
        ],
    }
}

/// Seconds since 1970.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
