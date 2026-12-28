use super::*;

/// A `/sys` in a folder of its own, with what a test puts in it.
struct Sys(PathBuf);

impl Sys {
    fn new(name: &str) -> Sys {
        let name = format!("paritas-topology-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("block")).unwrap();
        Sys(dir)
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.join("devices").join(path)
    }

    fn file(&self, path: &str, text: &str) {
        let at = self.at(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, format!("{text}\n")).unwrap();
    }

    fn link(&self, path: &str, to: &str) {
        std::os::unix::fs::symlink(self.at(to), self.at(path)).unwrap();
    }

    fn disk(&self, path: &str) {
        self.file(&format!("{path}/size"), "7814037168");
        let name = path.rsplit('/').next().unwrap();
        let block = self.0.join("block").join(name);
        std::os::unix::fs::symlink(self.at(path), block).unwrap();
    }

    fn read(&self) -> Topology {
        let pci = |slot: &str, class: &str, device: &str| PciDevice {
            slot: slot.into(),
            class: class.into(),
            vendor: "Maker".into(),
            device: device.into(),
            class_id: match class {
                "SATA controller" => "0106",
                "USB controller" => "0c03",
                _ => "0107",
            }
            .into(),
            ..PciDevice::default()
        };
        read_at(
            &self.0,
            &[
                pci("00:17.0", "SATA controller", "Six ports"),
                pci("00:14.0", "USB controller", "xHCI"),
                pci("01:00.0", "Serial Attached SCSI controller", "SAS3008"),
            ],
        )
    }
}

impl Drop for Sys {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Where each disk is: the names of the parts, from the computer to it.
fn ways(t: &Topology) -> Vec<String> {
    let part = |id: &str| t.parts.iter().find(|p| p.id == id).unwrap();
    let way = |d: &Drive| {
        let mut names = vec![d.disk.file_name().unwrap().to_str().unwrap().to_owned()];
        let mut up = Some(d.parent.clone());
        while let Some(id) = up {
            names.insert(0, part(&id).name.clone());
            up = part(&id).parent.clone();
        }
        names.join(" > ")
    };
    t.drives.iter().map(way).collect()
}

/// How many parts have something behind them: the computer of these tests has
/// a card and SATA ports in any case, which are listed when empty too.
fn used(t: &Topology) -> usize {
    let is = |p: &&Part| {
        t.drives.iter().any(|d| d.parent == p.id)
            || t.parts.iter().any(|o| o.parent.as_deref() == Some(&p.id))
    };
    t.parts.iter().filter(is).count()
}

#[test]
fn sas_expanders_one_behind_the_other() {
    let s = Sys::new("sas");
    let card = "pci0000:00/0000:00:01.0/0000:01:00.0/host0";
    s.file(&format!("{card}/scsi_host/host0/board_name"), "SAS9300-8i");
    let phy = |port: &str, phy: &str, rate: &str| {
        s.file(
            &format!("{port}/{phy}/sas_phy/{phy}/negotiated_linkrate"),
            rate,
        );
    };
    for n in 0..4 {
        phy(
            &format!("{card}/port-0:0"),
            &format!("phy-0:{n}"),
            "12.0 Gbit",
        );
    }
    let expander = |at: &str, id: &str, product: &str| {
        s.file(&format!("{at}/sas_expander/{id}/product_id"), product);
        s.file(&format!("{at}/sas_expander/{id}/vendor_id"), "LSI");
    };
    let first = format!("{card}/port-0:0/expander-0:0");
    expander(&first, "expander-0:0", "Front shelf");
    let second = format!("{first}/port-0:0:9/expander-0:1");
    expander(&second, "expander-0:1", "Rear shelf");
    let end = |at: &str, id: &str, disk: &str, bay: &str| {
        let port = format!("{at}/port-{id}");
        let end = format!("end_device-{id}");
        s.file(
            &format!("{port}/{end}/sas_device/{end}/bay_identifier"),
            bay,
        );
        phy(&port, &format!("phy-{id}"), "6.0 Gbit");
        s.disk(&format!("{port}/{end}/target0:0:1/0:0:1:0/block/{disk}"));
    };
    end(&first, "0:0:1", "sda", "3");
    end(&second, "0:1:2", "sdb", "0");
    end(card, "0:4", "sdc", "0");
    let t = s.read();
    assert_eq!(
        ways(&t),
        [
            "SAS9300-8i > Front shelf > sda",
            "SAS9300-8i > Front shelf > Rear shelf > sdb",
            "SAS9300-8i > sdc"
        ]
    );
    assert_eq!(used(&t), 3);
    assert_eq!(t.parts[0].at.as_deref(), Some("01:00.0"));
    assert_eq!(t.parts[1].link.as_deref(), Some("4 × 12 Gbit/s"));
    assert_eq!(t.parts[1].about.as_deref(), Some("LSI"));
    let sda = &t.drives[0];
    assert_eq!((sda.bay, sda.link.as_deref()), (Some(3), Some("6 Gbit/s")));
    let role = |d: &Path| (d == Path::new("/dev/sdb")).then(|| "disk 2".to_owned());
    let lines = lines(&t, &role);
    assert!(lines[0].starts_with("SAS9300-8i  ("), "{lines:?}");
    let has = |start: &str, end: &str| {
        let is = |l: &String| l.starts_with(start) && l.ends_with(end);
        assert!(lines.iter().any(is), "{start} … {end}: {lines:?}");
    };
    has("  /dev/sdc  3.6 TiB, bay 0", "unassigned");
    has("    Rear shelf  (LSI", ")");
    has("      /dev/sdb  3.6 TiB", "disk 2");
}

#[test]
fn sata_ports_and_a_multiplier() {
    let s = Sys::new("sata");
    let c = "pci0000:00/0000:00:17.0";
    let speed = |port: &str, link: &str, says: &str| {
        s.file(&format!("{c}/{port}/{link}/ata_link/{link}/sata_spd"), says);
    };
    speed("ata1", "link1", "6.0 Gbps");
    speed("ata2", "link2.0", "3.0 Gbps");
    speed("ata2", "link2.1", "3.0 Gbps");
    s.disk(&format!("{c}/ata1/host0/target0:0:0/0:0:0:0/block/sda"));
    s.disk(&format!("{c}/ata2/host1/target1:0:0/1:0:0:0/block/sdb"));
    s.disk(&format!("{c}/ata2/host1/target1:1:0/1:1:0:0/block/sdc"));
    let t = s.read();
    assert_eq!(
        ways(&t),
        [
            "Six ports > sda",
            "Six ports > SATA port multiplier > sdb",
            "Six ports > SATA port multiplier > sdc"
        ]
    );
    assert_eq!(t.drives[0].link.as_deref(), Some("6 Gbit/s"));
    assert_eq!(t.parts[0].about.as_deref(), Some("SATA controller, Maker"));
}

#[test]
fn a_usb_hub_is_one_though_it_has_two_halves() {
    let s = Sys::new("usb");
    let c = "pci0000:00/0000:00:14.0";
    let port = |bus: u32| format!("{c}/usb{bus}/{bus}-0:1.0/usb{bus}-port1");
    for (bus, speed, product) in [(1, "480", "USB2 Hub"), (2, "5000", "USB3 Hub")] {
        let hub = format!("{c}/usb{bus}/{bus}-1");
        s.file(&format!("{hub}/bDeviceClass"), "09");
        s.file(&format!("{hub}/speed"), speed);
        s.file(&format!("{hub}/product"), product);
        s.file(&format!("{}/connect_type", port(bus)), "hotplug");
        s.link(&format!("{}/device", port(bus)), &hub);
    }
    s.link(&format!("{}/peer", port(1)), &port(2));
    s.link(&format!("{}/peer", port(2)), &port(1));
    let disk = |at: &str, name: &str, lun: u32| {
        let host = format!("{c}/{at}:1.0/host3/target3:0:0/3:0:0:{lun}");
        s.disk(&format!("{host}/block/{name}"));
    };
    s.file(&format!("{c}/usb2/2-1/2-1.4/speed"), "5000");
    disk("usb2/2-1/2-1.4/2-1.4", "sda", 0);
    disk("usb1/1-1/1-1.2/1-1.2", "sdb", 0);
    // Two disks behind one plug.
    s.file(&format!("{c}/usb2/2-3/product"), "Two bays");
    disk("usb2/2-3/2-3", "sdc", 0);
    disk("usb2/2-3/2-3", "sdd", 1);
    let t = s.read();
    assert_eq!(
        ways(&t),
        [
            "xHCI > USB3 Hub > sda",
            "xHCI > USB3 Hub > sdb",
            "xHCI > Two bays > sdc",
            "xHCI > Two bays > sdd"
        ]
    );
    assert_eq!(used(&t), 3);
    assert_eq!(t.parts[2].kind, Kind::Enclosure);
    assert_eq!(t.drives[0].link, Some(usb_speed(5000.0)));
}

#[test]
fn nvme_cards_and_virtual_disks() {
    let s = Sys::new("rest");
    let c = "pci0000:00/0000:00:1d.0/0000:02:00.0";
    s.file(&format!("{c}/current_link_speed"), "8.0 GT/s PCIe");
    s.file(&format!("{c}/current_link_width"), "4");
    s.disk(&format!("{c}/nvme/nvme0/nvme0n1"));
    let card = "pci0000:00/0000:00:17.0/mmc_host/mmc0/mmc0:0001/block";
    s.disk(&format!("{card}/mmcblk0"));
    s.disk(&format!("{card}/mmcblk0boot0"));
    s.disk("bus/host0/target0:0:0/0:0:0:0/block/sda");
    s.disk("virtual/block/loop0");
    // A card reader with no card.
    let empty = "pci0000:00/0000:00:14.0/usb1/1-9/1-9:1.0/host8/target8:0:0/8:0:0:0/block/sdz";
    s.disk(empty);
    s.file(&format!("{empty}/size"), "0");
    let t = s.read();
    assert_eq!(
        ways(&t),
        [
            "Virtual disk controller > sda",
            "Six ports > mmcblk0",
            "PCI Express > nvme0n1"
        ]
    );
    assert_eq!(t.drives[2].link.as_deref(), Some("PCIe 3.0 ×4"));
    assert_eq!(used(&t), 3, "{:?}", t.parts);
}

/// A card and a shelf with no disks yet, behind one that has some.
#[test]
fn what_is_still_empty() {
    let s = Sys::new("empty");
    let card = "pci0000:00/0000:00:01.0/0000:01:00.0/host0";
    let first = format!("{card}/port-0:0/expander-0:0");
    let second = format!("{first}/port-0:0:9/expander-0:1");
    for (at, id) in [(&first, "expander-0:0"), (&second, "expander-0:1")] {
        s.file(&format!("{at}/sas_expander/{id}/product_id"), id);
        let class = s.0.join("class/sas_expander");
        std::fs::create_dir_all(&class).unwrap();
        let to = s.at(&format!("{at}/sas_expander/{id}"));
        std::os::unix::fs::symlink(to, class.join(id)).unwrap();
    }
    let t = s.read();
    assert!(t.drives.is_empty());
    let parts: Vec<_> = t
        .parts
        .iter()
        .map(|p| (&*p.name, p.parent.as_deref()))
        .collect();
    let card = Some("0000:01:00.0");
    // The SATA controller too; not the one for USB, which may have none ever.
    assert_eq!(
        parts,
        [
            ("SAS3008", None),
            ("expander-0:0", card),
            ("expander-0:1", Some("expander-0:0")),
            ("Six ports", None)
        ]
    );
    let lines = lines(&t, &|_| None);
    assert_eq!(lines.iter().filter(|l| l.trim() == "no disks").count(), 2);
}

#[test]
fn names_of_folders() {
    assert!(is_pci("0000:01:00.0") && !is_pci("0:0:0:0") && !is_pci("pci0000:00"));
    assert!(is_usb_port("2-1.3") && is_usb_port("1-1"));
    assert!(!is_usb_port("usb2") && !is_usb_port("2-1.3:1.0") && !is_usb_port("port-0:0"));
    assert_eq!((ata_port("ata12"), ata_port("atab")), (Some(12), None));
    assert_eq!(gigabits("<unknown>"), None);
}
