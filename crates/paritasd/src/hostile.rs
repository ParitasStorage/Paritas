//! Tests with damaged and made-up input for what comes from outside: disks
//! plugged in, settings backups and release lists sent in, and what drives,
//! a UPS or other programs say. Each reader may refuse it, but must not panic,
//! overflow or take ever longer.
//!
//! The input is valid text or bytes with a few things changed, so that it
//! gets past the first checks. It is made from a fixed seed: a failure comes
//! again. `PARITAS_HOSTILE_ROUNDS=1000000 cargo test hostile` tries for longer.

use std::fmt::Write;

/// Numbers that look random, the same each time (xorshift64*).
pub(crate) struct Dice(u64);

impl Dice {
    pub(crate) fn new(seed: u64) -> Dice {
        Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub(crate) fn roll(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.roll() % n.max(1) as u64) as usize
    }

    /// A number at the edge of something as often as not.
    pub(crate) fn number(&mut self) -> u64 {
        match self.below(6) {
            0 => 0,
            1 => u64::MAX - self.below(4096) as u64,
            2 => 1u64 << self.below(64),
            3 => (1u64 << self.below(64)) - 1,
            4 => self.below(4096) as u64,
            _ => self.roll(),
        }
    }

    /// `valid` with a few of its bytes changed, left out, doubled or cut off.
    pub(crate) fn damage(&mut self, valid: &[u8]) -> Vec<u8> {
        let mut out = valid.to_vec();
        for _ in 0..=self.below(6) {
            if out.is_empty() {
                break;
            }
            let at = self.below(out.len());
            match self.below(7) {
                0 => out[at] ^= 1 << self.below(8),
                1 => out[at] = self.roll() as u8,
                2 => out.truncate(at),
                3 => {
                    let end = (at + self.below(40)).min(out.len());
                    out.drain(at..end);
                }
                4 => {
                    let end = (at + self.below(200)).min(out.len());
                    let part = out[at..end].to_vec();
                    out.splice(at..at, part);
                }
                5 => {
                    let mut number = String::new();
                    let _ = write!(number, "{}", self.number());
                    out.splice(at..at, number.into_bytes());
                }
                _ => {
                    out[at] = *b"\0\n\"{}[]:,-/ \t.9\xff"
                        .get(self.below(17))
                        .unwrap_or(&b'0')
                }
            }
        }
        out
    }
}

/// How often each is tried.
pub(crate) fn rounds() -> u64 {
    std::env::var("PARITAS_HOSTILE_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(3000)
}

/// Gives `read` damaged forms of `valid`, `rounds()` times.
fn try_all(valid: &[&[u8]], read: impl Fn(&[u8])) {
    for seed in 0..rounds() {
        let mut dice = Dice::new(seed + 1);
        let from = valid[dice.below(valid.len())];
        read(&dice.damage(from));
    }
}

/// The same for text.
fn try_text(valid: &[&str], read: impl Fn(&str)) {
    let valid: Vec<&[u8]> = valid.iter().map(|v| v.as_bytes()).collect();
    try_all(&valid, |bytes| read(&String::from_utf8_lossy(bytes)));
}

#[test]
fn hostile_settings_backups() {
    let dir = std::env::temp_dir().join(format!("paritas-hostile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("paritas")).unwrap();
    std::fs::write(dir.join("hostname"), "tower\n").unwrap();
    std::fs::write(dir.join("paritas/shares.json"), r#"{"shares":[]}"#).unwrap();
    let valid = crate::stick::archive(&dir, "config").unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    try_all(&[&valid], |tar| {
        // Whatever it holds, it stays in the settings folder.
        for e in crate::stick::read_backup(tar).unwrap_or_default() {
            let rel = e.name.strip_prefix("config/").unwrap();
            assert!(!rel.split('/').any(|c| c == ".." || c.is_empty()));
        }
    });
    // Headers whose checksum is right, with made-up sizes and names.
    for seed in 0..rounds() {
        let mut dice = Dice::new(seed + 1);
        let mut tar = valid.clone();
        let size = format!("{:011o}\0", dice.number() & 0o77_777_777_777);
        tar[124..136].copy_from_slice(size.as_bytes());
        let name = [
            "config/a",
            "config/../b",
            "/etc/passwd",
            "config//",
            "config/\u{202e}x",
        ][dice.below(5)];
        tar[..100].fill(0);
        tar[..name.len()].copy_from_slice(name.as_bytes());
        tar[148..156].fill(b' ');
        let sum: u32 = tar[..512].iter().map(|&b| u32::from(b)).sum();
        tar[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        for e in crate::stick::read_backup(&tar).unwrap_or_default() {
            assert!(!e.name.contains("..") && e.name.starts_with("config/"));
        }
    }
}

#[test]
fn hostile_releases_and_sums() {
    let releases = br#"[{"tag_name":"v0.4.0","name":"x","body":"notes","prerelease":true,
        "published_at":"2026-12-23T21:40:00Z","assets":[{"name":"paritas-0.4.0.zip",
        "browser_download_url":"https://example.com/a.zip","size":563711715}]}]"#;
    try_all(&[releases], |json| {
        let _ = crate::update::parse_releases(json, "0.3.0");
    });
    let sums = format!(
        "{}  paritas/filesystem.squashfs\n{}  EFI/BOOT/grub.cfg\n",
        "a".repeat(64),
        "0".repeat(64)
    );
    try_text(&[&sums], |text| {
        let _ = crate::update::parse_sums(text);
    });
    let block = b"# GRUB Environment Block\nparitas_tried=1\nsaved_entry=0\n############";
    try_all(&[block], |bytes| {
        let _ = crate::update::env_parse(bytes);
    });
}

#[test]
fn hostile_disks_reports() {
    let smart = r#"{"smartctl":{"exit_status":64},"device":{"protocol":"ATA"},"model_name":"X",
        "serial_number":"S","smart_status":{"passed":true},"temperature":{"current":34},
        "power_on_time":{"hours":21380},"rotation_rate":5400,
        "ata_smart_attributes":{"table":[{"id":5,"name":"Reallocated_Sector_Ct","value":100,
        "worst":100,"thresh":10,"raw":{"value":8,"string":"8"}},{"id":197,"name":"P","value":1,
        "worst":1,"thresh":0,"raw":{"value":3,"string":"3"}}]},
        "ata_smart_self_test_log":{"standard":{"table":[{"type":{"string":"Short offline"},
        "status":{"value":0,"string":"Completed","passed":true},"lifetime_hours":21000}]}},
        "nvme_smart_health_information_log":{"percentage_used":3,"available_spare":100,
        "available_spare_threshold":10,"media_errors":0,"critical_warning":0}}"#;
    let limits = crate::health::Limits::default();
    try_text(&[smart], |text| {
        if let Ok(json) = serde_json::from_str(text) {
            let _ = crate::health::assess(&json, &limits);
            let _ = crate::health::parse_self_tests(&json);
        }
    });
}

#[test]
fn hostile_certificates() {
    use x509_parser::pem::Pem;
    let pem = crate::certificate::tests::CERT.as_bytes();
    let (_, whole) = x509_parser::pem::parse_x509_pem(pem).unwrap();
    assert!(crate::certificate::read(&whole.contents).is_ok());
    try_all(&[&whole.contents, pem], |bytes| {
        let _ = crate::certificate::read(bytes);
        for pem in Pem::iter_from_buffer(bytes) {
            if pem.is_err() {
                break;
            }
        }
    });
}

#[test]
fn hostile_hardware_reports() {
    use crate::hardware::*;
    let lspci = "Slot:\t00:1f.2\nClass:\tSATA controller [0106]\nVendor:\tIntel [8086]\n\
                 Device:\tX [3b22]\nRev:\t05\nDriver:\tahci\nModule:\tahci\n\n";
    try_text(&[lspci], |t| drop(parse_lspci(t)));
    let cpu =
        "processor\t: 0\nmodel name\t: A  CPU\nphysical id\t: 0\ncore id\t: 0\ncpu cores\t: 4\n";
    try_text(&[cpu], |t| drop(parse_cpuinfo(t)));
    try_text(&["MemTotal: 7980000 kB\nMemAvailable: 6500000 kB\n"], |t| {
        parse_meminfo(t);
    });
    try_text(
        &["4,1234,5678901,-;usb 2-2: reset\n SUBSYSTEM=usb\n DEVICE=c189:130\n"],
        |t| {
            drop(parse_kmsg(t));
        },
    );
    let journal = r#"{"MESSAGE":"sd 2:0:0:0: [sdb] I/O error\n","PRIORITY":"3","_SOURCE_MONOTONIC_TIMESTAMP":"2000000"}"#;
    let bytes = r#"{"MESSAGE":[104,105,255],"__MONOTONIC_TIMESTAMP":"2000000"}"#;
    try_text(&[journal, bytes], |t| drop(parse_journal_kernel(t)));
}

#[test]
fn hostile_docker_and_templates() {
    let config = r#"{"services":{"a":{"labels":{"paritas.owner":"1000:100"},"volumes":[
        {"type":"bind","source":"/mnt/user/media/x","target":"/m"},
        {"type":"bind","source":"/mnt/disk1/appdata/web/data","target":"/d"}]}}}"#;
    let own = std::path::Path::new("/mnt/disk1/appdata/web");
    try_text(&[config], |t| {
        for f in crate::docker::share_folders(t) {
            assert!(f.starts_with("/mnt/user"));
        }
        for (f, ..) in crate::docker::owned_folders(t, own) {
            let up = |c| matches!(c, std::path::Component::ParentDir);
            assert!(f.starts_with(own) && !f.components().any(up));
        }
    });
    let pulled = " 95e67d9a68c4 Downloading [=> ]  2.5MB/29.93GB\n a60f705b6f2b Extracting [> ]  \
                  1kB/99999999999999999999GB\n app Pulling \nlisten tcp4 0.0.0.0:443: bind: \
                  address already in use\n";
    try_text(&[pulled], |t| {
        let mut pull = crate::docker::Pull::default();
        for line in t.lines() {
            pull.hear(line);
            let _ = (pull.words(), crate::docker::port_taken(line));
        }
    });
    try_text(&["https://registry.example.com:5000/"], |t| {
        // What is taken names one folder below that of the certificates.
        if let Ok(a) = crate::docker_registries::address(t) {
            assert!(!a.is_empty() && !a.contains(['/', '\\', ' ', '@']) && a != ".." && a != ".");
        }
    });
    let counters = [
        "cpu  100 20 80 700 60 10 30 0 50 5\ncpu0 1 2 3 4\n",
        "MemTotal:        8000000 kB\nMemAvailable:    6000000 kB\n",
        "  189403 27419 2059 1899014 510618 480168 2691 162563466 0 3356160",
    ];
    try_text(&counters, crate::history::read_anything);
    let id = "4a1b".repeat(16);
    let (scope, stat) = (
        format!("docker-{id}.scope\nusage_usec 55322575\n"),
        "paritas-vm-web.service\nusage_usec 5\ninactive_file 120\n16625664",
    );
    try_text(&[&id, &scope, stat], crate::usage::read_anything);
    let template = &crate::vm_templates::TEMPLATES[0];
    let list = format!(
        r#"[{{"tag_name":"18.4","prerelease":false,"assets":[{{"name":"haos_ova-18.4.vmdk.zip",
        "size":560388845,"digest":"sha256:{}","browser_download_url":
        "https://github.com/home-assistant/operating-system/releases/download/18.4/a.zip"}}]}}]"#,
        "a".repeat(64)
    );
    try_text(&[&list], |t| {
        if let Ok(image) = template.newest(t) {
            assert!(
                image
                    .url
                    .starts_with("https://github.com/home-assistant/operating-system/")
            );
            assert!(image.sha256.len() == 64 && image.bytes > 0);
        }
    });
}
