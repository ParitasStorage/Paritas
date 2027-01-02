//! A made-up array for trying the interface without one: two parity disks
//! and four data disks, disk 3 missing and emulated from parity, disk 4
//! with corrected read errors and no filesystem yet (formatting it works),
//! and a few spare disks. Shares `media` and `backup` have settings and
//! files, `isos` is a folder found on disk 1; shares can be created,
//! changed, and removed while empty. Disk 3's failed disk,
//! `/dev/sde`, is still attached: detaching it and then rescanning finds a
//! new disk, `/dev/sdk`, in its place, as hot-swapping would. Replacing disk
//! 3 starts a rebuild that finishes after [`REBUILD`]; stopping stops it for
//! good (restart `paritas web --demo` to start over). Notifications,
//! their settings, disk details and self-tests are made up too: nothing is
//! sent, and self-tests end after [`SHORT_TEST`] or [`LONG_TEST`] (disk 4's
//! extended test fails). The password is [`PASSWORD`].

use crate::backend::{Backend, StatusResult};
use paritasd::control::{
    ArrayStatus, DeviceStatus, DiskContents, DiskDetail, DiskInfo, MemberStatus,
};
use paritasd::exports::{NfsExport, SmbExport, SmbSecurity};
use paritasd::health::{DiskHealth, HealthRecord, HealthState, SelfTest, SelfTestEntry, SelfTests};
use paritasd::names::{member_name, parse_member};
use paritasd::notify::{Delivery, Level, Notification, NotificationList, NotifyInfo, Settings};
use paritasd::shares::{Allocation, ShareConfig, ShareStatus};
use paritasd::system::{
    Interface, Network, Networks, PendingNetwork, SystemInfo, SystemSettings, VlanAddress, VlanOf,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The demo's logs kept from earlier boots: name, when the boot started,
/// and the text.
const DEMO_LOGS: [(&str, &str, &str); 2] = [
    (
        "2026-12-16-213000-warnings.log",
        "2026-12-16 21:30:00 UTC",
        "2026-12-16T23:58:12+0000 paritas[790]: paritasd: warning: Disk 3 is answering slowly\n",
    ),
    (
        "2026-12-15-080000-warnings.log",
        "2026-12-15 08:00:00 UTC",
        "2026-12-15T08:00:31+0000 kernel: usb 2-1.4: reset high-speed USB device\n",
    ),
];

/// The demo's password.
pub const PASSWORD: &str = "demo";

/// How long the demo counts what a share holds.
const COUNTING: Duration = Duration::from_secs(3);

/// How long the demo rebuild takes.
pub const REBUILD: Duration = Duration::from_secs(90);
/// How long taking a disk out does.
const TAKING_OUT: Duration = Duration::from_secs(20);

/// How long a demo short self-test takes.
pub const SHORT_TEST: Duration = Duration::from_secs(60);

/// How long a demo extended self-test takes.
pub const LONG_TEST: Duration = Duration::from_secs(300);

const TB: u64 = 1_000_000_000_000;

/// The demo server's made-up clock: 243 days behind until set, as a board
/// without a clock battery might be.
fn demo_clock(state: &State) -> u64 {
    (paritasd::notify::now() as i64 + state.clock_offset.unwrap_or(-243 * 86400)) as u64
}

/// The disks outside the array that may come into it, and their size in TB
/// (see [`Demo::disks`]).
const SPARES: [(&str, u64); 7] = [
    ("/dev/sdg", 8),
    ("/dev/sdh", 2),
    ("/dev/sdi", 4),
    ("/dev/sdj", 4),
    ("/dev/sdk", 8),
    ("/dev/sdl", 2),
    ("/dev/sdn", 10),
];

#[derive(Clone, Debug, Default)]
struct State {
    /// The certificate gotten for the page, and since when.
    acme: Option<(paritasd::acme::AcmeSettings, Instant)>,
    stopped: bool,
    /// Whether the share found on disk 1 was removed with its files.
    found_removed: bool,
    /// The shares counted, and since when.
    counted: std::collections::BTreeMap<String, Instant>,
    /// The filesystems checked (or repaired), by disk, and since when.
    fs_checks: std::collections::BTreeMap<String, (bool, Instant)>,
    /// Members whose health counts were acknowledged.
    acked: std::collections::BTreeSet<String>,
    /// Backups of the stick made in the demo (times).
    stick_backups: Vec<u64>,
    /// The drive that is made a copy of the boot drive, and since when.
    stick_copy: Option<(String, Instant)>,
    /// A parity check started in the demo: its policy, when it started
    /// (made-up Unix time and real instant), the time spent paused, and
    /// when it was paused if it is.
    check: Option<DemoCheck>,
    /// The demo's check schedule, once changed (days).
    check_every: Option<u32>,
    /// The hours its scheduled checks keep to.
    check_hours: Option<paritasd::quiet::Quiet>,
    /// Data disks taken out of the array, and since when: it takes as long
    /// as [`TAKING_OUT`].
    taken: BTreeMap<String, Instant>,
    /// The days between self-tests, once set.
    self_test_days: Option<u32>,
    /// Checks ended in the demo, newest last.
    checks_done: Vec<paritasd::check::Record>,
    /// The disk that replaced disk 3, and when.
    replaced: Option<(PathBuf, Instant)>,
    /// The member whose disk is being changed, the new disk, its bytes, and
    /// since when.
    changing: Option<(String, PathBuf, u64, Instant)>,
    /// Disks detached.
    detached: Vec<PathBuf>,
    /// Disks outside the array that were erased.
    erased: Vec<PathBuf>,
    /// The filesystems of the first four data disks, by their names, where
    /// they are not as at first: `None` for one erased.
    changed_fs: BTreeMap<String, Option<String>>,
    /// Whether a rescan after a detach found the new disk.
    inserted: bool,
    /// Data disks added in the demo: each disk, the bytes it uses, and
    /// when (folded in over a minute).
    added: Vec<(PathBuf, u64, Instant)>,
    /// The filesystems made on those, by the disk's name.
    formatted_added: std::collections::BTreeMap<String, String>,
    /// The filesystem made on disk 4, if any.
    formatted: Option<String>,
    /// Shares with settings, and whether each has files.
    shares: Option<Vec<(ShareConfig, bool)>>,
    /// The users; `None` until first changed.
    users: Option<Vec<String>>,
    /// The files on two disks: since when they are looked for, whether the
    /// second ones are removed then, and whether they were.
    doubles: Option<(Instant, bool)>,
    doubles_removed: bool,
    /// The share holding each user's own folder, if users have one.
    user_shares: Option<String>,
    /// The system's settings, once changed, and whether root has a password.
    system: Option<SystemSettings>,
    root_password: bool,
    /// A network change waiting to be confirmed, as on a real server.
    pending_network: Option<PendingNetwork>,
    /// How far the made-up clock is from the real one, in seconds; `None`
    /// until set: then it is 243 days behind, as a board without a clock
    /// battery might be.
    clock_offset: Option<i64>,
    /// The notifications, oldest first; `None` until first read.
    notifications: Option<Vec<Notification>>,
    /// The notification settings, secrets included; `None` until changed.
    notify: Option<Settings>,
    /// How the last (pretend) sending to each destination went.
    deliveries: Vec<Delivery>,
    /// Self-tests running, by member: which, and since when.
    tests: BTreeMap<String, (SelfTest, Instant)>,
    /// Self-tests run in the demo, newest first, by member.
    tests_done: BTreeMap<String, Vec<SelfTestEntry>>,
}

/// The demo's notifications at first, oldest first.
fn initial_notifications() -> Vec<Notification> {
    let now = paritasd::notify::now();
    let n = |id, ago: u64, level, subject: &str, body: &str, read| Notification {
        id,
        time: now - ago,
        level,
        subject: subject.into(),
        body: body.into(),
        read,
        unsent: Vec::new(),
        later: None,
    };
    vec![
        n(1, 9 * 86_400, Level::Info, "The array started", "", true),
        n(
            2,
            6 * 86_400,
            Level::Warning,
            "Disk 3 is 92% full",
            "Free some space, or add a disk.",
            true,
        ),
        n(
            3,
            2 * 86_400,
            Level::Warning,
            "Disk 4: 3 read errors corrected from parity",
            "3 since the array started. Check its health (SMART) and its cable.",
            true,
        ),
        n(
            4,
            2 * 86_400 - 600,
            Level::Warning,
            "Disk 4 health: warning",
            "8 sectors pending reallocation; 3 reallocated sectors",
            true,
        ),
        n(
            5,
            5 * 3600,
            Level::Warning,
            "The array is degraded: it can survive 1 more disk failure",
            "Replace or put back the missing disk.",
            false,
        ),
        n(
            6,
            5 * 3600,
            Level::Alert,
            "Disk 3 is missing",
            "Its data is emulated from parity until it is replaced or put back.",
            false,
        ),
    ]
}

/// The demo's notification settings at first.
fn initial_notify() -> Settings {
    Settings {
        email: Some(paritasd::notify::Email {
            server: "smtp.example.com".into(),
            username: "nas@example.com".into(),
            password: "demo-password".into(),
            from: "Paritas <nas@example.com>".into(),
            to: vec!["admin@example.com".into()],
            level: Level::Warning,
            ..Default::default()
        }),
        push: vec![paritasd::notify::Push {
            id: 1,
            service: paritasd::notify::Service::Ntfy {
                url: "https://ntfy.sh/paritas-demo".into(),
                token: String::new(),
            },
            level: Level::Info,
        }],
        ..Settings::default()
    }
}

/// A made-up health history: a reading a day for 30 days, ending with
/// `h`. Disk 4's bad sectors appear in the last week.
fn demo_history(name: &str, h: &DiskHealth) -> Vec<HealthRecord> {
    (0..30u64)
        .map(|i| {
            let back = 29 - i;
            let mut r = HealthRecord::of(h);
            r.time = h.checked_at - back * 86_400;
            r.temperature = h.temperature.map(|t| t + (i as i64 * 7 % 5) - 2);
            r.power_on_hours = h.power_on_hours.map(|p| p - back * 24);
            r.state = if h.state == HealthState::Standby {
                HealthState::Ok
            } else {
                h.state
            };
            if name == "disk 4" {
                let pending = [(22, 0), (23, 1), (25, 3), (27, 5), (29, 8)]
                    .iter()
                    .rev()
                    .find(|(day, _)| i >= *day)
                    .map_or(0, |(_, n)| *n);
                let reallocated = match i {
                    0..25 => 0,
                    25..28 => 1,
                    _ => 3,
                };
                r.pending = Some(pending);
                r.reallocated = Some(reallocated);
                r.problems.clear();
                if pending > 0 {
                    r.problems
                        .push(format!("{pending} sectors pending reallocation"));
                }
                if reallocated > 0 {
                    r.problems
                        .push(format!("{reallocated} reallocated sectors"));
                }
                r.state = if r.problems.is_empty() {
                    HealthState::Ok
                } else {
                    HealthState::Warning
                };
            }
            r
        })
        .collect()
}

fn test_length(test: SelfTest) -> Duration {
    if test == SelfTest::Long {
        LONG_TEST
    } else {
        SHORT_TEST
    }
}

fn test_kind(test: SelfTest) -> &'static str {
    if test == SelfTest::Long {
        "Extended offline"
    } else {
        "Short offline"
    }
}

/// Ends the demo self-tests whose time is up: logged, and told.
fn settle_tests(state: &mut State) {
    let done: Vec<String> = state
        .tests
        .iter()
        .filter(|(_, (test, at))| at.elapsed() >= test_length(*test))
        .map(|(m, _)| m.clone())
        .collect();
    for member in done {
        let (test, _) = state.tests.remove(&member).expect("listed");
        let fails = member == "disk 4" && test == SelfTest::Long;
        let entry = SelfTestEntry {
            kind: test_kind(test).into(),
            status: if fails {
                "Completed: read failure"
            } else {
                "Completed without error"
            }
            .into(),
            passed: Some(!fails),
            hours: None,
            lba: fails.then_some(1_234_567_890),
        };
        let who = {
            let mut c = member.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        };
        let list = state
            .notifications
            .get_or_insert_with(initial_notifications);
        let id = list.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        list.push(Notification {
            id,
            time: paritasd::notify::now(),
            level: if fails { Level::Alert } else { Level::Info },
            subject: format!(
                "{who}: self-test {}",
                if fails { "failed" } else { "passed" }
            ),
            body: format!(
                "{}: {}{}",
                entry.kind,
                entry.status,
                if fails {
                    " (first bad sector 1234567890). Replace the disk soon."
                } else {
                    ""
                }
            ),
            read: false,
            unsent: Vec::new(),
            later: None,
        });
        state.tests_done.entry(member).or_default().insert(0, entry);
    }
}

/// The demo system's settings, at first.
fn initial_system() -> SystemSettings {
    SystemSettings {
        hostname: "paritas".into(),
        timezone: "UTC".into(),
        time_servers: vec![],
        kernel_options: String::new(),
        network: Networks::default(),
        ssh_keys: vec![],
    }
}

/// A made-up ATA attribute table matching a disk's health.
fn demo_attributes(h: &DiskHealth) -> Vec<paritasd::health::SmartAttribute> {
    let row = |id: u64, name: &str, value: u64, worst: u64, threshold: u64, raw: String| {
        paritasd::health::SmartAttribute {
            id: Some(id),
            name: name.into(),
            value: Some(value),
            worst: Some(worst),
            threshold: Some(threshold),
            raw,
            failed: None,
        }
    };
    let n = |v: Option<u64>| v.unwrap_or(0);
    let temp = h.temperature.unwrap_or(35) as u64;
    vec![
        row(1, "Raw_Read_Error_Rate", 100, 100, 44, "0".into()),
        row(3, "Spin_Up_Time", 95, 93, 0, "0".into()),
        row(4, "Start_Stop_Count", 100, 100, 20, "1284".into()),
        row(
            5,
            "Reallocated_Sector_Ct",
            100 - n(h.reallocated).min(90),
            100 - n(h.reallocated).min(90),
            10,
            n(h.reallocated).to_string(),
        ),
        row(7, "Seek_Error_Rate", 88, 60, 45, "671290815".into()),
        row(
            9,
            "Power_On_Hours",
            57,
            57,
            0,
            n(h.power_on_hours).to_string(),
        ),
        row(10, "Spin_Retry_Count", 100, 100, 97, "0".into()),
        row(12, "Power_Cycle_Count", 100, 100, 20, "212".into()),
        row(
            190,
            "Airflow_Temperature_Cel",
            100 - temp,
            55,
            40,
            format!("{temp} (Min/Max 22/{})", temp + 6),
        ),
        row(193, "Load_Cycle_Count", 98, 98, 0, "4410".into()),
        row(
            194,
            "Temperature_Celsius",
            temp,
            45,
            0,
            format!("{temp} (0 18 0 0 0)"),
        ),
        row(
            197,
            "Current_Pending_Sector",
            100,
            100,
            0,
            n(h.pending).to_string(),
        ),
        row(
            198,
            "Offline_Uncorrectable",
            100,
            100,
            0,
            n(h.uncorrectable).to_string(),
        ),
        row(
            199,
            "UDMA_CRC_Error_Count",
            200,
            200,
            0,
            n(h.crc_errors).to_string(),
        ),
    ]
}

/// A disk in a USB enclosure whose bridge hides SMART.
fn usb_disk() -> Option<DiskHealth> {
    Some(DiskHealth {
        note: Some("/dev/sdg: Unknown USB bridge [0x152d:0x0578 (0x214)]".into()),
        checked_at: 1_797_000_000,
        ..DiskHealth::default()
    })
}

/// Shares with files that have no settings: found on disk 1.
const FOUND: &str = "isos";

fn initial_shares() -> Vec<(ShareConfig, bool)> {
    vec![
        (
            ShareConfig {
                name: "backup".into(),
                allocation: Allocation::FillUp,
                min_free: 50 << 30,
                disks: Some(vec![1, 2]),
                smb: SmbExport {
                    security: SmbSecurity::Private,
                    hidden: true,
                    write: vec!["alice".into()],
                    ..SmbExport::default()
                },
                ..ShareConfig::default()
            },
            true,
        ),
        (
            ShareConfig {
                name: "media".into(),
                keep_together: true,
                snapshots: paritasd::snapshots::Keep {
                    hourly: 24,
                    daily: 7,
                    weekly: 4,
                    monthly: 0,
                },
                cache: paritasd::cache::CacheMode::Yes,
                min_free: 20 << 30,
                smb: SmbExport {
                    security: SmbSecurity::Secure,
                    write: vec!["alice".into(), "bob".into()],
                    recycle_days: 30,
                    ..SmbExport::default()
                },
                nfs: NfsExport {
                    hosts: "192.168.1.0/24".into(),
                    read_only: true,
                },
                ..ShareConfig::default()
            },
            true,
        ),
    ]
}

/// A parity check in the demo: it goes at [`DEMO_CHECK_RATE`].
#[derive(Clone, Debug)]
struct DemoCheck {
    policy: paritasd::check::Policy,
    started: u64,
    at: Instant,
    paused_for: std::time::Duration,
    paused_at: Option<Instant>,
}

/// How fast the demo's check goes: a hard disk's speed.
const DEMO_CHECK_RATE: u64 = 180_000_000;

/// What the demo checks: its largest data disk.
const DEMO_CHECK_TOTAL: u64 = 8 * TB;

impl DemoCheck {
    fn running(&self) -> paritasd::check::Running {
        let now = self.paused_at.unwrap_or_else(Instant::now);
        let ran = now.duration_since(self.at).saturating_sub(self.paused_for);
        paritasd::check::Running {
            array_uuid: DEMO_UUID.into(),
            started: self.started,
            scheduled: false,
            policy: self.policy,
            position: (ran.as_millis() as u64 * DEMO_CHECK_RATE / 1000).min(DEMO_CHECK_TOTAL),
            total: DEMO_CHECK_TOTAL,
            paused: self.paused_at.is_some(),
            at_any_time: false,
            millis: ran.as_millis() as u64,
            found: Default::default(),
        }
    }
}

/// The demo array's UUID.
const DEMO_UUID: &str = "3f6c2a1e-8b4d-4e7a-9c15-0d2b6e8f4a71";

/// The demo array.
#[derive(Debug, Default)]
pub struct Demo {
    state: Mutex<State>,
    prefs: paritasd::prefs::Prefs,
    /// The demo's updates: what would start next, and the last install.
    next: Mutex<Option<String>>,
    updater: paritasd::update::Updater,
    /// The demo's spin-down delays, and the disks spun down (when).
    spin: paritasd::spindown::SpinDown,
    spun_down: Mutex<BTreeMap<String, u64>>,
    /// The demo's files.
    files: crate::demo_files::DemoFiles,
    /// The demo's Docker.
    docker: crate::demo_docker::DemoDocker,
    vms: crate::demo_vms::DemoVms,
    wifi: crate::demo_wifi::DemoWifi,
    tailscale: crate::demo_tailscale::DemoTailscale,
    remotes: crate::demo_remotes::DemoRemotes,
    pools: crate::demo_pools::DemoPools,
    encryption: crate::demo_encryption::DemoEncryption,
    undelete: crate::demo_undelete::DemoUndelete,
    /// What the array was called by the user; *Main* before.
    array_name: Mutex<Option<String>>,
    allowlist: Mutex<paritasd::allowlist::AllowlistSettings>,
    spin_up: Mutex<paritasd::spinup::SpinUpSettings>,
    mirror: crate::demo_mirror::DemoMirror,
    ups: crate::demo_ups::DemoUps,
    sas: crate::demo_sas::DemoSas,
    sums: crate::demo_sums::DemoSums,
    snapshots: crate::demo_snapshots::DemoSnapshots,
    transfers: crate::demo_transfers::DemoTransfers,
    /// The demo's cache.
    cache: crate::demo_cache::DemoCache,
    emptying: crate::demo_empty::DemoEmpty,
    growing: crate::demo_grow::DemoGrow,
}

/// The version the demo runs, and those it pretends are published.
const DEMO_RUNNING: &str = "0.1.0";
const DEMO_PREVIOUS: &str = "0.0.9";

impl Demo {
    fn array_name(&self) -> String {
        let name = self.array_name.lock().unwrap().clone();
        name.unwrap_or_else(|| "Main".into())
    }

    /// The names of the shares, and of the one kept for Docker's projects.
    fn share_names(&self) -> std::collections::BTreeSet<String> {
        let shares = self.shares().ok().flatten().unwrap_or_default();
        shares
            .into_iter()
            .map(|s| s.config.name)
            .chain([paritasd::docker::APPDATA.to_string()])
            .collect()
    }

    /// A demo array with disk 3 missing.
    pub fn new() -> Demo {
        let demo = Demo::default();
        // Made at these times however late the page asks: a backup keeps its
        // name.
        let now = paritasd::notify::now();
        demo.state.lock().unwrap().stick_backups =
            vec![now - 6 * 3600, now - 30 * 3600 - 600, now - 4 * 86_400];
        demo
    }

    /// The disks outside the array; `cache`: the one the cache is on.
    fn spares(state: &State, cache: Option<&Path>) -> Vec<DiskInfo> {
        let disk = |path: &str, tb: u64, model: &str, contents| DiskInfo {
            serial: Some(format!(
                "DEMO{}{tb}",
                path.trim_start_matches("/dev/").to_uppercase()
            )),
            transport: Some(
                if path.contains("nvme") {
                    "nvme"
                } else {
                    "sata"
                }
                .into(),
            ),
            link_mbps: None,
            path: path.into(),
            bytes: tb * TB,
            model: Some(model.into()),
            contents,
            // The demo's members are whole terabytes: a disk gives its size.
            data_bytes: Some(tb * TB),
            health: None,
        };
        let mut disks = vec![
            disk(
                "/dev/sde",
                4,
                "Demo HDD 4TB",
                DiskContents::Unreadable {
                    why: "/dev/sde: read: Input/output error (os error 5)".into(),
                },
            ),
            disk("/dev/sdg", 8, "Demo HDD 8TB", DiskContents::Blank),
            disk("/dev/sdh", 2, "Demo HDD 2TB", DiskContents::Blank),
            disk("/dev/sdi", 4, "Demo HDD 4TB", DiskContents::Data),
            disk(
                "/dev/nvme0n1",
                1,
                "Demo SSD 1TB",
                DiskContents::InUse {
                    why: "it or a partition on it is mounted or in use".into(),
                },
            ),
            disk(
                "/dev/sdj",
                4,
                "Demo HDD 4TB",
                DiskContents::OtherArray {
                    array_uuid: "9a0e4c2d-17b3-4f6a-8d5e-2c41b07f9e13".into(),
                    member: "disk 1".into(),
                },
            ),
        ];
        // A USB disk on a USB 2 hub, as small boards often have.
        let mut usb = disk("/dev/sdl", 2, "Demo USB HDD 2TB", DiskContents::Blank);
        usb.transport = Some("usb".into());
        usb.link_mbps = Some(480);
        disks.push(usb);
        if state.inserted {
            disks.push(disk("/dev/sdk", 8, "Demo HDD 8TB", DiskContents::Blank));
        }
        // The cache's SSD, once it is no longer the cache.
        let mut ssd = disk(
            crate::demo_cache::DISK,
            1,
            "Demo SSD 500GB",
            DiskContents::Data,
        );
        ssd.bytes = TB / 2;
        ssd.data_bytes = Some(TB / 2);
        disks.push(ssd);
        disks.retain(|d| Some(d.path.as_path()) != cache);
        for d in &mut disks {
            if state.erased.contains(&d.path) {
                d.contents = DiskContents::Blank;
            }
        }
        // A disk larger than parity: used only in part as a data disk.
        disks.push(disk("/dev/sdn", 10, "Demo HDD 10TB", DiskContents::Blank));
        let used = state.replaced.as_ref().map(|(p, _)| p);
        disks.retain(|d| {
            !state.detached.contains(&d.path)
                && Some(&d.path) != used
                && !state.added.iter().any(|(p, ..)| p == &d.path)
        });
        // Health, as the server reads it for disks it can read: the used
        // 4 TB disk has a few reallocated sectors, the USB one hides SMART.
        for d in &mut disks {
            if matches!(
                d.contents,
                DiskContents::InUse { .. } | DiskContents::Unreadable { .. }
            ) {
                continue;
            }
            d.health = if d.transport.as_deref() == Some("usb") {
                usb_disk()
            } else if d.contents == DiskContents::Data {
                Some(DiskHealth {
                    state: HealthState::Warning,
                    problems: vec!["12 reallocated sectors".into()],
                    temperature: Some(37),
                    reallocated: Some(12),
                    rotational: Some(true),
                    checked_at: 1_797_000_000,
                    ..DiskHealth::default()
                })
            } else {
                Some(DiskHealth {
                    state: HealthState::Ok,
                    temperature: Some(31),
                    rotational: Some(true),
                    checked_at: 1_797_000_000,
                    ..DiskHealth::default()
                })
            };
        }
        disks
    }
}

impl Demo {
    fn check_info(state: &State) -> paritasd::control::CheckInfo {
        let now = paritasd::notify::now();
        let mut history = state.checks_done.clone();
        history.reverse();
        history.push(paritasd::check::Record {
            array_uuid: DEMO_UUID.into(),
            started: now - 12 * 86400 - 11 * 3600,
            ended: now - 12 * 86400,
            scheduled: true,
            policy: paritasd::check::Policy::Report,
            outcome: paritasd::check::Outcome::Finished,
            error: None,
            seconds: 11 * 3600 + 7 * 60,
            found: paritasd::check::Found {
                checked: DEMO_CHECK_TOTAL,
                ..Default::default()
            },
            files: None,
        });
        // One that found something: with two parity disks, the disk too.
        let file = |path: &str, disk: &str, sure| paritasd::damage::FileAt {
            path: path.into(),
            disk: disk.into(),
            sure,
        };
        history.push(paritasd::check::Record {
            array_uuid: DEMO_UUID.into(),
            started: now - 42 * 86400 - 11 * 3600,
            ended: now - 42 * 86400,
            scheduled: true,
            policy: paritasd::check::Policy::Report,
            outcome: paritasd::check::Outcome::Finished,
            error: None,
            seconds: 11 * 3600 + 21 * 60,
            found: paritasd::check::Found {
                checked: DEMO_CHECK_TOTAL,
                mismatched: 5120,
                attributed: [("disk 2".to_string(), 4096)].into(),
                unattributed: 1024,
                ..Default::default()
            },
            files: Some(paritasd::damage::Files {
                files: vec![
                    file("/mnt/disk2/photos/2019/lake.jpg", "disk 2", true),
                    file("/mnt/disk1/media/films/harbour.mkv", "disk 1", false),
                    file("/mnt/disk3/backup/laptop.tar", "disk 3", false),
                ],
                ..Default::default()
            }),
        });
        let every = state
            .check_every
            .unwrap_or(paritasd::check::DEFAULT_EVERY_DAYS);
        let running = state.check.as_ref().map(DemoCheck::running);
        let seconds_left = running
            .as_ref()
            .filter(|r| !r.paused)
            .map(|r| (r.total - r.position) / DEMO_CHECK_RATE);
        paritasd::control::CheckInfo {
            running,
            waiting: false,
            waiting_for: None,
            slowed: false,
            seconds_left,
            every_days: every,
            next_due: (every > 0).then(|| {
                let book = paritasd::check::Book {
                    next_due: Some(now - 12 * 86400 + u64::from(every) * 86400),
                    hours: state.check_hours.clone(),
                    ..Default::default()
                };
                let time = paritasd::quiet::time_of_day();
                book.next_start(now, time).unwrap_or(now)
            }),
            hours: state.check_hours.clone(),
            out_of_hours: false,
            history,
        }
    }
}

impl Demo {
    /// The shares in pools, each with its pool's UUID.
    fn pooled_shares(&self) -> Vec<(String, String)> {
        let shares = self.shares().ok().flatten().unwrap_or_default();
        shares
            .into_iter()
            .filter_map(|s| Some((s.config.pool?, s.config.name)))
            .collect()
    }

    /// The unassigned disk at `disk`, if the cache can be on it.
    fn disk_for_cache(&self, disk: &Path, erase: bool) -> Result<DiskInfo, String> {
        let spares = self.disks()?;
        let Some(found) = spares.into_iter().find(|d| d.path == disk) else {
            return Err(format!(
                "{} is not an unassigned disk: see Storage › Unassigned Disks",
                disk.display()
            ));
        };
        match &found.contents {
            DiskContents::InUse { why } | DiskContents::Unreadable { why } => {
                Err(format!("{}: {why}", disk.display()))
            }
            DiskContents::OtherArray { .. } if !erase => Err(format!(
                "{} belongs to another array: pass --erase to destroy it",
                disk.display()
            )),
            _ => Ok(found),
        }
    }
}

impl Backend for Demo {
    fn file_roots(&self) -> Result<Vec<paritasd::files::FileRoot>, String> {
        Ok(self.files.roots())
    }

    fn list_files(
        &self,
        _who: Option<&str>,
        place: &str,
        path: &str,
    ) -> Result<Vec<paritasd::files::FileEntry>, String> {
        self.files.list(place, path)
    }

    fn make_folder(
        &self,
        _who: Option<&str>,
        place: &str,
        path: &str,
        name: &str,
    ) -> Result<String, String> {
        self.files.make_folder(place, path, name)
    }

    fn rename_file(
        &self,
        who: Option<&str>,
        place: &str,
        path: &str,
        name: &str,
    ) -> Result<String, String> {
        self.files.rename(who, place, path, name)
    }

    fn file_op(&self, who: Option<&str>, op: paritasd::files::FileOp) -> Result<String, String> {
        self.files.op(who, op)
    }

    fn file_jobs(&self) -> Result<Vec<paritasd::files::FileJob>, String> {
        Ok(self.files.jobs())
    }

    fn cancel_file_job(&self, id: u64) -> Result<String, String> {
        self.files.cancel(id)
    }

    fn open_file(
        &self,
        _who: Option<&str>,
        place: &str,
        path: &str,
    ) -> Result<(crate::Reader, String, u64), String> {
        let (name, data) = self.files.contents(place, path)?;
        let bytes = data.len() as u64;
        Ok((Box::new(std::io::Cursor::new(data)), name, bytes))
    }

    fn start_upload(
        &self,
        _who: Option<&str>,
        _place: &str,
        _path: &str,
        _name: &str,
        _bytes: u64,
    ) -> Result<(std::fs::File, String), String> {
        Err("the demo keeps no uploads".into())
    }

    fn undo_file_job(&self, who: Option<&str>, id: u64) -> Result<String, String> {
        self.files.undo(who, id)
    }

    fn locate_file(
        &self,
        place: &str,
        path: &str,
    ) -> Result<Vec<paritasd::files::FileRoot>, String> {
        self.files.locate(place, path)
    }

    fn open_zip(
        &self,
        _who: Option<&str>,
        _place: &str,
        _items: &[String],
    ) -> Result<(crate::Reader, String), String> {
        Err("the demo makes no zips: folders download on a real server".into())
    }

    fn fetch_url(
        &self,
        _place: &str,
        _path: &str,
        _url: &str,
        _conflict: paritasd::files::Conflict,
    ) -> Result<String, String> {
        Err("the demo downloads nothing from the internet".into())
    }

    fn write_image(
        &self,
        _place: &str,
        _path: &str,
        _disk: &Path,
        _confirm: &str,
    ) -> Result<String, String> {
        Err("the demo writes no disks".into())
    }

    fn mount_disk(&self, disk: &Path) -> Result<String, String> {
        self.files.mount(disk, true)
    }

    fn unmount_disk(&self, disk: &Path) -> Result<String, String> {
        self.files.mount(disk, false)
    }

    fn parity_check(
        &self,
        action: &str,
        policy: Option<String>,
        every_days: Option<u32>,
        hours: Option<String>,
        _array: Option<String>,
    ) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        let now = paritasd::notify::now();
        match action {
            "start" => {
                if state.check.is_some() {
                    return Err("a parity check is already running".into());
                }
                let policy = paritasd::check::Policy::parse(policy.as_deref().unwrap_or("report"))?;
                state.check = Some(DemoCheck {
                    policy,
                    started: now,
                    at: Instant::now(),
                    paused_for: Default::default(),
                    paused_at: None,
                });
                Ok("parity check started".into())
            }
            "pause" | "resume" => {
                let c = state.check.as_mut().ok_or("no parity check is running")?;
                match (action, c.paused_at) {
                    ("pause", None) => c.paused_at = Some(Instant::now()),
                    ("resume", Some(at)) => {
                        c.paused_for += at.elapsed();
                        c.paused_at = None;
                    }
                    _ => {}
                }
                Ok(format!("parity check {action}d"))
            }
            "cancel" => {
                let c = state.check.take().ok_or("no parity check is running")?;
                let r = c.running();
                state.checks_done.push(paritasd::check::Record {
                    array_uuid: DEMO_UUID.into(),
                    started: r.started,
                    ended: now,
                    scheduled: false,
                    policy: r.policy,
                    outcome: paritasd::check::Outcome::Cancelled,
                    error: None,
                    seconds: r.millis / 1000,
                    found: paritasd::check::Found {
                        checked: r.position,
                        ..Default::default()
                    },
                    files: None,
                });
                Ok("parity check cancelled".into())
            }
            "schedule" => {
                match hours.as_deref() {
                    None => {}
                    Some("any") => state.check_hours = None,
                    Some(text) => {
                        state.check_hours = Some(paritasd::quiet::Quiet::parse(text)?);
                    }
                }
                state.check_every = every_days.or(state.check_every);
                let days = state
                    .check_every
                    .unwrap_or(paritasd::check::DEFAULT_EVERY_DAYS);
                Ok(match &state.check_hours {
                    _ if days == 0 => "parity checks are no longer scheduled".into(),
                    None => format!("parity is checked every {days} days, at any time of day"),
                    Some(h) => format!("parity is checked every {days} days, from {h} only"),
                })
            }
            other => Err(format!("{other:?} is not a parity check action")),
        }
    }

    fn status(&self) -> StatusResult {
        let state = self.state.lock().unwrap();
        if state.stopped {
            return Ok(None);
        }
        let member = |name: &str, disk: &str, tb: u64| MemberStatus {
            name: name.into(),
            state: "active".into(),
            disk: Some(disk.into()),
            // Made-up serial numbers; disk 4 is on a slow link.
            about: Some(paritasd::control::DiskAbout {
                model: None,
                // Of a spare that took a member's place: the spare's own.
                serial: Some(match SPARES.iter().find(|(path, _)| *path == disk) {
                    Some((path, tb)) => format!("DEMO{}{tb}", path[5..].to_uppercase()),
                    None => format!("DEMO{:04}", name.bytes().map(u32::from).sum::<u32>()),
                }),
                transport: Some(if name == "disk 4" { "usb" } else { "sata" }.into()),
                link_mbps: (name == "disk 4").then_some(480),
            }),
            bytes: tb * TB,
            checkpoint: None,
            per_second: None,
            seconds_left: None,
            read_errors: 0,
            write_errors: 0,
            slow_io: Default::default(),
            lost: Vec::new(),
            suspect: Vec::new(),
            set_aside: None,
            failed: None,
            health: None,
            spin: None,
        };
        let healthy = |temp: i64, hours: u64, model: &str| {
            Some(DiskHealth {
                state: HealthState::Ok,
                checked_at: 1_797_000_000,
                model: Some(model.into()),
                rotational: Some(true),
                smart_passed: Some(true),
                temperature: Some(temp),
                power_on_hours: Some(hours),
                reallocated: Some(0),
                pending: Some(0),
                uncorrectable: Some(0),
                crc_errors: Some(0),
                ..DiskHealth::default()
            })
        };
        let (disk3, emulated, spare, rebuilding) = match &state.replaced {
            None => (
                MemberStatus {
                    state: "missing".into(),
                    disk: None,
                    about: None,
                    ..member("disk 3", "", 4)
                },
                true,
                Some(1),
                vec![],
            ),
            Some((path, at)) if at.elapsed() < REBUILD => {
                let done = at.elapsed().as_secs_f64() / REBUILD.as_secs_f64();
                (
                    MemberStatus {
                        state: "rebuilding".into(),
                        checkpoint: Some((done * (4 * TB) as f64) as u64 / 4096 * 4096),
                        health: usb_disk(),
                        ..member("disk 3", &path.to_string_lossy(), 4)
                    },
                    false,
                    Some(1),
                    vec!["disk 3".into()],
                )
            }
            Some((path, _)) => (
                MemberStatus {
                    health: usb_disk(),
                    ..member("disk 3", &path.to_string_lossy(), 4)
                },
                false,
                Some(2),
                vec![],
            ),
        };
        let mut members = vec![
            MemberStatus {
                health: healthy(34, 21_380, "WDC WD80EFZZ"),
                ..member("disk 1", "/dev/sdc", 8)
            },
            MemberStatus {
                health: healthy(36, 21_377, "WDC WD80EFZZ"),
                ..member("disk 2", "/dev/sdd", 8)
            },
            disk3,
            MemberStatus {
                read_errors: 3,
                write_errors: 0,
                slow_io: Default::default(),
                lost: Vec::new(),
                suspect: Vec::new(),
                set_aside: None,
                failed: None,
                bytes: self.growing.bytes(),
                health: healthy(41, 38_102, "ST6000VN001").map(|h| DiskHealth {
                    state: HealthState::Warning,
                    problems: vec![
                        "8 sectors pending reallocation".into(),
                        "3 reallocated sectors".into(),
                    ],
                    pending: Some(8),
                    reallocated: Some(3),
                    ..h
                }),
                ..member("disk 4", "/dev/sdf", 4)
            },
            MemberStatus {
                health: healthy(38, 9_840, "ST8000VN004"),
                ..member("parity P", "/dev/sda", 8)
            },
            MemberStatus {
                health: healthy(35, 9_838, "ST8000VN004").map(|h| DiskHealth {
                    state: HealthState::Standby,
                    note: Some("spun down; showing the last reading".into()),
                    ..h
                }),
                ..member("parity Q", "/dev/sdb", 8)
            },
        ];
        for (k, (path, bytes, at)) in state.added.iter().enumerate() {
            let folding = at.elapsed() < REBUILD;
            members.insert(
                4 + k,
                MemberStatus {
                    state: if folding { "foldingin" } else { "active" }.into(),
                    checkpoint: folding.then(|| {
                        let done = at.elapsed().as_secs_f64() / REBUILD.as_secs_f64();
                        (done * *bytes as f64) as u64 / 4096 * 4096
                    }),
                    bytes: *bytes,
                    health: healthy(30, 12, "Demo HDD"),
                    ..member(&format!("disk {}", 5 + k), &path.to_string_lossy(), 0)
                },
            );
        }
        let mut devices: Vec<DeviceStatus> = [8, 8, 4, 4]
            .into_iter()
            .enumerate()
            .map(|(slot, tb)| {
                let changed = state.changed_fs.get(&format!("disk {}", slot + 1));
                let filesystem = match slot {
                    _ if changed.is_some() => changed.cloned().flatten(),
                    3 => state.formatted.clone(),
                    1 => Some("btrfs".into()),
                    _ => Some("xfs".into()),
                };
                let bytes = if slot == 3 {
                    self.growing.bytes()
                } else {
                    tb * TB
                };
                // Used: 71%, 38%, 92% of disks 1 to 3; a new filesystem's own.
                let full = if changed.is_some() {
                    0
                } else {
                    [71, 38, 92, 0][slot]
                };
                let used = full * bytes / 100 + 7_000_000_000;
                DeviceStatus {
                    name: format!("disk {}", slot + 1),
                    path: format!("/dev/ublkb{slot}").into(),
                    bytes,
                    emulated: slot == 2 && emulated,
                    mount_point: filesystem
                        .as_ref()
                        .map(|_| format!("/mnt/disk{}", slot + 1).into()),
                    space: filesystem.as_ref().map(|_| paritasd::fs::Space {
                        bytes: bytes - bytes / 200,
                        used,
                        free: bytes - bytes / 200 - used,
                    }),
                    filesystem,
                    mount_error: None,
                    fs_check: None,
                    unknown_data: false,
                    encrypted: false,
                    locked: false,
                    pending: false,
                }
            })
            .collect();
        for (k, (_, bytes, _)) in state.added.iter().enumerate() {
            let name = format!("disk {}", 5 + k);
            let filesystem = state.formatted_added.get(&name).cloned();
            devices.push(DeviceStatus {
                path: format!("/dev/ublkb{}", 4 + k).into(),
                bytes: *bytes,
                emulated: false,
                mount_point: filesystem
                    .as_ref()
                    .map(|_| format!("/mnt/disk{}", 5 + k).into()),
                space: filesystem.as_ref().map(|_| paritasd::fs::Space {
                    bytes: *bytes,
                    used: 0,
                    free: *bytes,
                }),
                name,
                filesystem,
                mount_error: None,
                fs_check: None,
                unknown_data: false,
                encrypted: false,
                locked: false,
                pending: false,
            });
        }
        let emptying = self.emptying.status();
        if let Some(e) = emptying.as_ref().filter(|e| e.closed()) {
            // What was moved is on the other disks now.
            let part = e.bytes as f64 / e.plan.bytes.max(1) as f64;
            let mut moved = |name: &str, bytes: f64| {
                if let Some(space) = devices
                    .iter_mut()
                    .find(|d| d.name == name)
                    .and_then(|d| d.space.as_mut())
                {
                    space.used = (space.used as f64 + bytes * part) as u64;
                    space.free = space.bytes - space.used;
                }
            };
            for share in &e.plan.shares {
                for (disk, bytes) in &share.to {
                    moved(disk, *bytes as f64);
                    moved(&e.disk, -(*bytes as f64));
                }
            }
        }
        let (growing, room) = self.growing.status();
        Ok(Some(ArrayStatus {
            name: None,
            beside: Vec::new(),
            pid: std::process::id(),
            array_uuid: DEMO_UUID.into(),
            generation: 214,
            region_size: 64 << 20,
            devices,
            spare_redundancy: spare,
            rebuilding,
            dirty_regions: 2,
            parity_in_doubt: 0,
            self_test_days: state.self_test_days.unwrap_or(90),
            parity_check: Demo::check_info(&state),
            catching_up: None,
            spin_down_minutes: self.spin.settings().minutes,
            summary: Default::default(),
            cache: self.cache.status().map(Box::new),
            emptying: emptying.map(Box::new),
            changing: state
                .changing
                .as_ref()
                .and_then(|(member, disk, total, at)| {
                    // A minute for the whole of it.
                    let took = at.elapsed().as_secs();
                    (took < 60).then(|| paritasd::control::ChangeStatus {
                        member: member.clone(),
                        disk: disk.clone(),
                        done: total / 60 * took,
                        total: *total,
                        seconds_left: Some(60 - took),
                    })
                }),
            growing,
            room,
            members: {
                let down = self.spun_down.lock().unwrap();
                for m in &mut members {
                    let mut spin = self.spin.state(&m.name);
                    spin.down_since = down.get(&m.name).copied();
                    spin.idle_seconds = if spin.down_since.is_some() { 3600 } else { 12 };
                    m.spin = Some(spin);
                    if let Some(h) = m.health.as_mut().filter(|_| state.acked.contains(&m.name)) {
                        if let Some(a) = paritasd::health::Acknowledged::of(h) {
                            a.apply(h);
                        }
                    }
                }
                members
            },
        })
        .map(|mut s| {
            for (name, since) in &state.taken {
                s.devices.retain(|d| d.name != *name);
                let part = since.elapsed().as_secs_f64() / TAKING_OUT.as_secs_f64();
                if part >= 1.0 {
                    s.members.retain(|m| m.name != *name);
                    s.spare_redundancy = Some(
                        2 - s
                            .members
                            .iter()
                            .filter(|m| m.state.starts_with("missing"))
                            .count(),
                    );
                } else if let Some(m) = s.members.iter_mut().find(|m| m.name == *name) {
                    let missing = m.state.starts_with("missing");
                    m.state = if missing {
                        "missingfoldingout"
                    } else {
                        "foldingout"
                    }
                    .into();
                    m.checkpoint = Some((m.bytes as f64 * part) as u64);
                }
            }
            for d in &mut s.devices {
                let Some((repair, at)) = state.fs_checks.get(&d.name) else {
                    continue;
                };
                let done = at.elapsed() >= COUNTING;
                let filesystem = d.filesystem.clone().unwrap_or_default();
                let outcome = if *repair {
                    paritasd::fscheck::Outcome::Repaired
                } else {
                    paritasd::fscheck::Outcome::Clean
                };
                let now = paritasd::notify::now();
                d.fs_check = Some(paritasd::fscheck::FsCheck {
                    message: if done {
                        paritasd::fscheck::words(outcome, &d.name, &filesystem, *repair)
                    } else {
                        String::new()
                    },
                    filesystem,
                    repair: *repair,
                    drop_log: false,
                    started: now - at.elapsed().as_secs(),
                    ended: done.then_some(now),
                    outcome: done.then_some(outcome),
                    said: [
                        "Phase 1 - find and verify superblock...",
                        "Phase 2 - using internal log",
                    ]
                    .map(String::from)
                    .to_vec(),
                });
                if !done {
                    d.mount_point = None;
                    d.space = None;
                }
            }
            for m in &mut s.members {
                if let Some(at) = m.checkpoint {
                    let rate = m.bytes / REBUILD.as_secs().max(1);
                    m.per_second = Some(rate);
                    m.seconds_left = Some(m.bytes.saturating_sub(at) / rate.max(1));
                }
            }
            s.summary = paritasd::control::HealthSummary::of(&s);
            s
        }))
    }

    fn disks(&self) -> Result<Vec<DiskInfo>, String> {
        let state = self.state.lock().unwrap();
        let mut spares = Demo::spares(&state, self.cache.disk().as_deref());
        let second = self.cache.second_disk();
        let pooled = self.pools.disks();
        spares.retain(|d| Some(&d.path) != second.as_ref() && !pooled.contains(&d.path));
        Ok(spares)
    }

    fn add_disk(
        &self,
        disk: &Path,
        erase: bool,
        parity: bool,
        _array: Option<String>,
    ) -> Result<String, String> {
        let spares = self.disks()?;
        let mut state = self.state.lock().unwrap();
        if parity {
            return Err(
                "this demo keeps to two parity disks, P and Q: a server takes up to six".into(),
            );
        }
        let busy = match &state.replaced {
            None => Some("disk 3 is Missing"),
            Some((_, at)) if at.elapsed() < REBUILD => Some("disk 3 is Rebuilding"),
            _ => state
                .added
                .iter()
                .any(|(.., at)| at.elapsed() < REBUILD)
                .then_some("the disk added last is FoldingIn"),
        };
        if let Some(busy) = busy {
            return Err(format!(
                "{busy}: a disk can be added only when every member is active"
            ));
        }
        let Some(spare) = spares.iter().find(|d| d.path == disk) else {
            return Err(format!("{}: no such disk", disk.display()));
        };
        match &spare.contents {
            DiskContents::Blank => {}
            DiskContents::InUse { why } => {
                return Err(format!("{} is in use: {why}", disk.display()));
            }
            DiskContents::Unreadable { why } => return Err(why.clone()),
            _ if !erase => {
                return Err(format!(
                    "{} is not blank; pass --erase to destroy its contents",
                    disk.display()
                ));
            }
            _ => {}
        }
        // Parity holds 8 TB: a larger disk uses that much.
        let whole = spare.data_bytes.unwrap_or(spare.bytes);
        let bytes = whole.min(8 * TB);
        let slot = 4 + state.added.len();
        state
            .added
            .push((disk.to_path_buf(), bytes, Instant::now()));
        let was_stopped = std::mem::replace(&mut state.stopped, false);
        self.docker.set_array(true);
        self.vms.set_array(true);
        let added = paritasd::runtime::Added {
            member: paritasd::names::parse_member(&format!("disk{}", slot + 1))?,
            data_bytes: bytes,
            unused: whole - bytes,
            alone: false,
        };
        Ok(if was_stopped {
            added.words(disk, None)
        } else {
            added.words_while_served(disk)
        })
    }

    fn replace(&self, member: &str, disk: &Path, erase: bool) -> Result<String, String> {
        let spares = self.disks()?;
        let mut state = self.state.lock().unwrap();
        let member = paritasd::names::parse_member(member)?;
        let name = paritasd::names::member_name(member);
        if name != "disk 3" || state.replaced.is_some() {
            return Err(format!(
                "{name} is not missing; only a missing member can be replaced"
            ));
        }
        let Some(spare) = spares.iter().find(|d| d.path == disk) else {
            return Err(format!("{}: no such disk", disk.display()));
        };
        if spare.contents != DiskContents::Blank && !erase {
            return Err(format!(
                "{} is not blank; pass --force to destroy its contents",
                disk.display()
            ));
        }
        if spare.bytes < 4 * TB {
            return Err(format!("{} is too small for disk 3", disk.display()));
        }
        state.replaced = Some((disk.to_path_buf(), Instant::now()));
        Ok(format!(
            "disk 3 replaced by {}; rebuilding in the background",
            disk.display()
        ))
    }

    fn change_disk(&self, member: &str, disk: &Path, erase: bool) -> Result<String, String> {
        let spares = self.disks()?;
        let name = paritasd::names::member_name(paritasd::names::parse_member(member)?);
        let spare = spares
            .iter()
            .find(|d| d.path == disk)
            .ok_or_else(|| format!("{}: no such disk", disk.display()))?;
        if spare.contents != DiskContents::Blank && !erase {
            return Err(format!(
                "{} is not blank: choose to erase it, or pick another disk",
                disk.display()
            ));
        }
        let mut state = self.state.lock().unwrap();
        if name == "disk 3" && state.replaced.is_none() {
            return Err(
                "disk 3 is missing, so there is nothing to copy from it: a missing disk is \
                 replaced"
                    .into(),
            );
        }
        state.changing = Some((name.clone(), disk.into(), spare.bytes, Instant::now()));
        Ok(format!(
            "{name} is being copied to {}; the old disk is used, and the array protected, until \
             that is done",
            disk.display()
        ))
    }

    fn erase(&self, disk: &str, confirm: &str, serial: Option<&str>) -> Result<String, String> {
        use paritasd::erase::{Target, another_disk, refusal};
        match Target::parse(disk, confirm)? {
            Target::Disk(path) => {
                let disks = self.disks()?;
                let info = disks
                    .iter()
                    .find(|d| d.path == path)
                    .ok_or_else(|| format!("{} is not an unassigned disk", path.display()))?;
                let why = match &info.contents {
                    // The demo's array is known.
                    DiskContents::OtherArray { .. } => None,
                    _ => refusal(info, None, false),
                };
                let why = another_disk(info, serial).or(why);
                if let Some(why) = why {
                    return Err(why);
                }
                self.state.lock().unwrap().erased.push(path.clone());
                Ok(format!("{} is erased: it is blank now", path.display()))
            }
            Target::Slot(slot) => {
                let name = format!("disk {}", slot + 1);
                let status = self.status()?.ok_or("the array is not running")?;
                let device = status
                    .devices
                    .iter()
                    .find(|d| d.name == name)
                    .ok_or_else(|| format!("{name} is not served"))?;
                if device.emulated {
                    return Err(format!(
                        "{name} is missing: its files are made from the other disks. Replace it \
                         first"
                    ));
                }
                if device.filesystem.is_none() {
                    return Err(format!("{name} has no filesystem: it can be formatted"));
                }
                let mut state = self.state.lock().unwrap();
                if slot < 4 {
                    state.changed_fs.insert(name.clone(), None);
                } else {
                    state.formatted_added.remove(&name);
                }
                Ok(format!(
                    "the filesystem on {name} is erased, with all its files: format it anew"
                ))
            }
        }
    }

    fn grow(&self, member: &str, cancel: bool) -> Result<String, String> {
        if self.state.lock().unwrap().stopped {
            return Err("the array is not running".into());
        }
        self.growing.act(member, cancel)
    }

    fn cancel_change(&self, _array: Option<String>) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        let (name, disk, ..) = state.changing.take().ok_or("no disk is being changed")?;
        Ok(format!(
            "cancelled: {name} keeps its old disk, and {} is blank",
            disk.display()
        ))
    }

    fn stop(&self) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        state.stopped = true;
        self.docker.set_array(false);
        self.vms.set_array(false);
        Ok("stopping: the array devices are being removed".into())
    }

    fn stopped(&self) -> Result<Option<paritasd::control::StoppedStatus>, String> {
        let state = self.state.lock().unwrap().clone();
        if !state.stopped {
            return Ok(None);
        }
        // The array as it would start: the live view, without the run's
        // read errors.
        let live = Demo {
            state: Mutex::new(State {
                acme: None,
                stopped: false,
                ..state
            }),
            prefs: Default::default(),
            next: Default::default(),
            updater: Default::default(),
            spin: Default::default(),
            spun_down: Default::default(),
            files: Default::default(),
            docker: Default::default(),
            vms: crate::demo_vms::DemoVms::default(),
            wifi: Default::default(),
            tailscale: Default::default(),
            remotes: Default::default(),
            undelete: Default::default(),
            array_name: Mutex::default(),
            allowlist: Default::default(),
            spin_up: Default::default(),
            mirror: Default::default(),
            ups: Default::default(),
            sas: Default::default(),
            sums: Default::default(),
            snapshots: Default::default(),
            transfers: Default::default(),
            cache: Default::default(),
            pools: Default::default(),
            encryption: Default::default(),
            emptying: Default::default(),
            growing: Default::default(),
        };
        let s = live.status()?.expect("not stopped");
        Ok(Some(paritasd::control::StoppedStatus {
            pid: s.pid,
            array_uuid: Some(s.array_uuid),
            generation: s.generation,
            clean: true,
            members: s
                .members
                .into_iter()
                .map(|m| MemberStatus {
                    read_errors: 0,
                    write_errors: 0,
                    slow_io: Default::default(),
                    lost: Vec::new(),
                    suspect: Vec::new(),
                    set_aside: None,
                    failed: None,
                    ..m
                })
                .collect(),
            not_found: Vec::new(),
            returning: Vec::new(),
            spare_redundancy: s.spare_redundancy,
            problem: None,
            last_error: None,
            held: None,
            starting: false,
        }))
    }

    fn start(&self, _force: bool) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if !state.stopped {
            return Err("the array is already running".into());
        }
        state.stopped = false;
        self.growing.started();
        self.docker.set_array(true);
        self.vms.set_array(true);
        Ok("starting the array".into())
    }

    fn detach(&self, disk: &Path) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        let Some(found) = Demo::spares(&state, self.cache.disk().as_deref())
            .into_iter()
            .find(|d| d.path == disk)
        else {
            return Err(format!(
                "{} is in use (mounted, part of the array, or under another device); \
                 it cannot be detached",
                disk.display()
            ));
        };
        if matches!(found.contents, DiskContents::InUse { .. }) {
            return Err(format!(
                "{} is in use; it cannot be detached",
                disk.display()
            ));
        }
        state.detached.push(disk.to_path_buf());
        Ok(format!(
            "{} is spun down and detached: it can be pulled out now",
            disk.display()
        ))
    }

    fn rescan(&self) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if !state.detached.is_empty() {
            state.inserted = true;
        }
        Ok("asked 2 disk controller(s) to look for new disks".into())
    }

    fn shares(&self) -> Result<Option<Vec<ShareStatus>>, String> {
        let Some(status) = self.status()? else {
            return Ok(None);
        };
        let mut state = self.state.lock().unwrap();
        let shares = state.shares.get_or_insert_with(initial_shares).clone();
        let mut all: Vec<(ShareConfig, bool, bool)> = shares
            .into_iter()
            .map(|(c, files)| (c, files, true))
            .collect();
        if !state.found_removed && !all.iter().any(|(c, ..)| c.name == FOUND) {
            all.push((
                ShareConfig {
                    name: FOUND.into(),
                    ..ShareConfig::default()
                },
                true,
                false,
            ));
        }
        all.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        let cached = self.cache.disk().is_some();
        Ok(Some(
            all.into_iter()
                .map(|(config, _, configured)| {
                    let usable: Vec<&DeviceStatus> = status
                        .devices
                        .iter()
                        .enumerate()
                        .filter(|(i, d)| {
                            d.space.is_some()
                                && config.disks.as_ref().is_none_or(|n| n.contains(&(i + 1)))
                        })
                        .map(|(_, d)| d)
                        .collect();
                    let pool = config.pool.as_deref().and_then(|p| self.pools.name_of(p));
                    let mut on_disks: Vec<String> = if let Some(name) = pool {
                        vec![name]
                    } else if configured {
                        usable.iter().map(|d| d.name.clone()).collect()
                    } else {
                        vec!["disk 1".into()]
                    };
                    if cached && config.cache != paritasd::cache::CacheMode::No {
                        on_disks.insert(0, "cache".into());
                    }
                    let space = usable
                        .iter()
                        .fold(None, |sum: Option<paritasd::fs::Space>, d| {
                            let s = d.space.expect("filtered");
                            let sum = sum.unwrap_or(paritasd::fs::Space {
                                bytes: 0,
                                used: 0,
                                free: 0,
                            });
                            Some(paritasd::fs::Space {
                                bytes: sum.bytes + s.bytes,
                                used: sum.used + s.used,
                                free: sum.free + s.free,
                            })
                        });
                    let counted = state.counted.get(&config.name);
                    let counting = counted.is_some_and(|at| at.elapsed() < COUNTING);
                    let size = counted.filter(|_| !counting).map(|at| {
                        let held = |(i, place): (usize, &String)| {
                            let files = 1840 / (i as u64 + 1) + config.name.len() as u64 * 97;
                            paritasd::sizes::Held {
                                place: place.clone(),
                                files,
                                bytes: files * 412_000_000,
                            }
                        };
                        paritasd::sizes::Size {
                            at: paritasd::notify::now() - (at.elapsed() - COUNTING).as_secs(),
                            held: on_disks.iter().enumerate().map(held).collect(),
                            unread: 0,
                        }
                    });
                    ShareStatus {
                        size,
                        counting,
                        mount_point: Some(format!("/mnt/user/{}", config.name).into()),
                        on_disks,
                        space,
                        error: None,
                        warnings: Vec::new(),
                        configured,
                        config,
                    }
                })
                .collect(),
        ))
    }

    fn save_share(&self, config: ShareConfig) -> Result<String, String> {
        paritasd::shares::check_name(&config.name)?;
        paritasd::exports::check(&config)?;
        let users = self.users()?;
        if let Some(u) = config
            .smb
            .read
            .iter()
            .chain(&config.smb.write)
            .find(|u| !users.contains(u))
        {
            return Err(format!(
                "there is no Paritas user {u}: add them with paritas user add"
            ));
        }
        if let Some(disks) = &config.disks {
            if disks.is_empty() {
                return Err("a share needs at least one disk".into());
            }
            if let Some(n) = disks.iter().find(|&&n| !(1..=4).contains(&n)) {
                return Err(format!("there is no disk {n}"));
            }
        }
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        let shares = state.shares.get_or_insert_with(initial_shares);
        let name = config.name.clone();
        let message = match shares.iter_mut().find(|(c, _)| c.name == name) {
            Some((c, _)) => {
                *c = config;
                format!("share {name} updated")
            }
            None => {
                let files = name == FOUND;
                shares.push((config, files));
                if files {
                    format!("share {name} updated")
                } else {
                    format!("share {name} created: /mnt/user/{name}")
                }
            }
        };
        Ok(message)
    }

    fn remove_share(&self, name: &str, delete_files: bool) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        let shares = state.shares.get_or_insert_with(initial_shares);
        let files = match shares.iter().find(|(c, _)| c.name == name) {
            Some((_, files)) => *files,
            None if name == FOUND => true,
            None => return Err(format!("there is no share {name}")),
        };
        if files && !delete_files {
            return Err(format!(
                "share {name} is not empty (/mnt/disk1/{name} has files): move or delete them first"
            ));
        }
        shares.retain(|(c, _)| c.name != name);
        if name == FOUND {
            state.found_removed = true;
        }
        Ok(if files {
            format!("share {name} removed, with its files on 1 disk (demo: nothing is deleted)")
        } else {
            format!("share {name} removed")
        })
    }

    fn users(&self) -> Result<Vec<String>, String> {
        let state = self.state.lock().unwrap();
        Ok(state
            .users
            .clone()
            .unwrap_or_else(|| vec!["alice".into(), "bob".into()]))
    }

    fn add_user(&self, name: &str, password: &str) -> Result<String, String> {
        paritasd::exports::check_user_name(name)?;
        if password.is_empty() {
            return Err("a password must not be empty or span lines".into());
        }
        let mut users = self.users()?;
        if users.iter().any(|u| u == name) || name == "root" {
            return Err(format!("{name} already has an account on this system"));
        }
        users.push(name.into());
        users.sort();
        self.state.lock().unwrap().users = Some(users);
        Ok(format!("user {name} added"))
    }

    fn set_password(&self, name: &str, password: &str) -> Result<String, String> {
        if !self.users()?.iter().any(|u| u == name) {
            return Err(format!("there is no Paritas user {name}"));
        }
        if password.is_empty() {
            return Err("a password must not be empty or span lines".into());
        }
        Ok(format!("password of {name} changed"))
    }

    fn user_shares(&self) -> Result<Option<String>, String> {
        Ok(self.state.lock().unwrap().user_shares.clone())
    }

    fn set_user_shares(&self, share: Option<String>) -> Result<String, String> {
        if let Some(name) = &share {
            let shares = self.shares()?.unwrap_or_default();
            if !shares.iter().any(|s| &s.config.name == name) {
                return Err(format!("there is no share {name}"));
            }
        }
        self.state.lock().unwrap().user_shares = share.clone();
        Ok(match share {
            Some(name) => format!("each user has a share of their own, a folder in share {name}"),
            None => "users have no share of their own (their folders and files stay)".into(),
        })
    }

    fn remove_user(&self, name: &str) -> Result<String, String> {
        let mut users = self.users()?;
        if !users.iter().any(|u| u == name) {
            return Err(format!("there is no Paritas user {name}"));
        }
        users.retain(|u| u != name);
        let mut state = self.state.lock().unwrap();
        state.users = Some(users);
        for (share, _) in state.shares.get_or_insert_with(initial_shares).iter_mut() {
            share.smb.read.retain(|u| u != name);
            share.smb.write.retain(|u| u != name);
        }
        Ok(format!("user {name} removed"))
    }

    fn system(&self) -> Result<SystemInfo, String> {
        let mut state = self.state.lock().unwrap();
        // Not confirmed in time: undone.
        let clock = demo_clock(&state);
        if let Some(p) = state.pending_network.take_if(|p| p.until <= clock) {
            let mut back = state.system.clone().unwrap_or_else(initial_system);
            back.network = p.old;
            state.system = Some(back);
        }
        let settings = state.system.clone().unwrap_or_else(initial_system);
        let address = match &settings.network.main {
            Network::Static {
                interface, address, ..
            } if interface == "enp2s0" => address.clone(),
            _ => "192.168.1.23/24".into(),
        };
        let gateway = match &settings.network.main {
            Network::Static { gateway, .. } => gateway.clone(),
            Network::Dhcp => Some("192.168.1.1".into()),
        };
        let mut interfaces = vec![
            Interface {
                name: "enp2s0".into(),
                mac: "52:54:00:12:34:56".into(),
                up: true,
                addresses: vec![address],
                gateway,
                vlan: None,
            },
            Interface {
                name: "enp3s0".into(),
                mac: "52:54:00:12:34:57".into(),
                up: false,
                addresses: vec![],
                gateway: None,
                vlan: None,
            },
        ];
        for v in &settings.network.vlans {
            let Some(over) = interfaces.iter().find(|i| i.name == v.interface) else {
                continue;
            };
            interfaces.push(Interface {
                name: v.name(),
                mac: over.mac.clone(),
                up: over.up,
                addresses: match &v.address {
                    VlanAddress::None => vec![],
                    VlanAddress::Dhcp => vec![format!("10.0.{}.23/24", v.id % 256)],
                    VlanAddress::Static { address, .. } => vec![address.clone()],
                },
                gateway: None,
                vlan: Some(VlanOf {
                    id: v.id,
                    interface: v.interface.clone(),
                }),
            });
        }
        interfaces.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(SystemInfo {
            managed: true,
            version: Some("demo".into()),
            kernel_options_state: (!settings.kernel_options.is_empty())
                .then_some(paritasd::update::OptionsState::NextStart),
            settings,
            root_password_set: state.root_password,
            time: demo_clock(&state),
            clock_synced: false,
            pending_network: state.pending_network.clone(),
            interfaces,
            timezones: [
                "UTC",
                "America/Chicago",
                "America/Los_Angeles",
                "America/New_York",
                "Asia/Tokyo",
                "Australia/Sydney",
                "Europe/Berlin",
                "Europe/London",
            ]
            .map(String::from)
            .to_vec(),
        })
    }

    fn set_system(&self, mut settings: SystemSettings) -> Result<String, String> {
        paritasd::system::check(&mut settings)?;
        if !self.system()?.timezones.contains(&settings.timezone) {
            return Err(format!("{:?} is not a time zone", settings.timezone));
        }
        let old = self.system()?.settings.network;
        let mut state = self.state.lock().unwrap();
        let clock = demo_clock(&state);
        let mut message = "settings saved (demo: nothing is changed)".to_string();
        if settings.network != old {
            let back_to = state.pending_network.take().map_or(old, |p| p.old);
            if settings.network != back_to {
                state.pending_network = Some(PendingNetwork {
                    old: back_to,
                    new: settings.network.clone(),
                    until: clock + paritasd::system::CONFIRM_SECS,
                });
                message += &format!(
                    ": confirm the network change within {} seconds, or it is undone",
                    paritasd::system::CONFIRM_SECS
                );
            }
        }
        state.system = Some(settings);
        Ok(message)
    }

    fn docker(&self) -> Result<paritasd::docker::DockerInfo, String> {
        Ok(self.docker.info())
    }

    fn set_cache(
        &self,
        disk: &Path,
        filesystem: Option<String>,
        erase: bool,
        mirror: Option<&Path>,
        _encrypt: Option<bool>,
    ) -> Result<String, String> {
        let found = self.disk_for_cache(disk, erase)?;
        let mut blank = found.contents == DiskContents::Blank;
        if let Some(second) = mirror {
            if second == disk {
                return Err("choose two disks".into());
            }
            blank &= self.disk_for_cache(second, erase)?.contents == DiskContents::Blank;
        }
        self.cache.set(
            disk,
            found.model.as_deref().unwrap_or("disk"),
            found.bytes,
            filesystem,
            blank,
            erase,
            mirror,
        )
    }

    fn mirror_cache(
        &self,
        disk: &Path,
        _instead: Option<&Path>,
        erase: bool,
    ) -> Result<String, String> {
        let found = self.disk_for_cache(disk, erase)?;
        let blank = found.contents == DiskContents::Blank;
        self.cache.mirror(disk, blank, erase)
    }

    fn remove_cache(&self, force: bool) -> Result<String, String> {
        let mut holding = Vec::new();
        let mut kept = Vec::new();
        if self.cache.waiting() {
            holding.push("media".to_string());
        }
        for s in self.shares()?.unwrap_or_default() {
            if matches!(
                s.config.cache,
                paritasd::cache::CacheMode::Only | paritasd::cache::CacheMode::Prefer
            ) {
                holding.push(s.config.name.clone());
                kept.push(s.config.name);
            }
        }
        holding.sort();
        holding.dedup();
        self.cache.remove(force, &holding, &kept)
    }

    fn set_cache_settings(
        &self,
        min_free: Option<u64>,
        mover_at: Option<String>,
    ) -> Result<String, String> {
        self.cache.settings(min_free, mover_at)
    }

    fn mover(&self, action: &str) -> Result<String, String> {
        self.cache.mover(action)
    }

    fn take_out(&self, disk: &str) -> Result<String, String> {
        let name = paritasd::names::member_name(paritasd::names::parse_member(disk)?);
        let status = self.status()?.ok_or("the array is stopped")?;
        let Some(device) = status.devices.iter().find(|d| d.name == name) else {
            return Err(format!("{name} is not a data disk of the array"));
        };
        if let Some(m) = status
            .members
            .iter()
            .find(|m| m.name != name && m.state != "active")
        {
            return Err(format!(
                "{} is {}: a disk can be taken out only while every other one is in use",
                m.name, m.state
            ));
        }
        let emptied = status
            .emptying
            .is_some_and(|e| e.disk == name && e.phase == paritasd::empty::Phase::Empty);
        if device.mount_point.is_some() && !emptied {
            return Err(format!("{name} was not emptied: empty it first"));
        }
        if emptied {
            self.emptying
                .act(DEMO_UUID, &Vec::new(), "stop", None, &[], None)?;
        }
        let mut state = self.state.lock().unwrap();
        state.taken.insert(name.clone(), Instant::now());
        Ok(format!(
            "{name} is being taken out of the array, in the background; a notification tells \
             when it can be pulled out"
        ))
    }

    fn empty_disk(
        &self,
        action: &str,
        disk: Option<String>,
        to: Vec<String>,
        order: Option<String>,
        share: Option<String>,
    ) -> Result<String, String> {
        if share.is_some() {
            return Err("this demo has one array only".into());
        }
        let status = self.status()?.ok_or("the array is stopped")?;
        let disks = status
            .devices
            .iter()
            .filter_map(|d| {
                let slot = d.name.strip_prefix("disk ")?.parse::<usize>().ok()? - 1;
                d.space
                    .as_ref()
                    .map(|s| (slot, s.bytes, s.used, !d.emulated))
            })
            .collect();
        self.emptying.act(
            DEMO_UUID,
            &disks,
            action,
            disk.as_deref(),
            &to,
            order.as_deref(),
        )
    }

    fn set_docker(
        &self,
        enabled: Option<bool>,
        disk: Option<String>,
        look_for_updates: Option<bool>,
    ) -> Result<String, String> {
        self.docker.set(enabled, disk, look_for_updates)
    }

    fn look_for_images(&self) -> Result<String, String> {
        self.docker.look()
    }

    fn set_registry(
        &self,
        registry: paritasd::docker_registries::NewRegistry,
    ) -> Result<String, String> {
        self.docker.set_registry(&registry)
    }

    fn remove_registry(&self, address: &str) -> Result<String, String> {
        self.docker.remove_registry(address)
    }

    fn project_env(&self, name: &str) -> Result<String, String> {
        self.docker.env(name)
    }

    fn compose_file(&self, name: &str) -> Result<String, String> {
        self.docker.compose(name)
    }

    fn save_project(
        &self,
        name: &str,
        compose: &str,
        env: Option<&str>,
        autostart: Option<bool>,
    ) -> Result<String, String> {
        let said = self.docker.save(name, compose, env, autostart)?;
        self.docker.check_shares(name, &self.share_names());
        Ok(said)
    }

    fn remove_project(&self, name: &str) -> Result<String, String> {
        self.docker.remove(name)
    }

    fn project_action(&self, name: &str, action: &str) -> Result<String, String> {
        let said = self.docker.act(name, action)?;
        self.docker.check_shares(name, &self.share_names());
        Ok(said)
    }

    fn project_logs(&self, name: &str, lines: u32) -> Result<String, String> {
        self.docker.logs(name, lines)
    }

    fn set_self_tests(&self, every_days: u32) -> Result<String, String> {
        // The server's own rules and words.
        let said = paritasd::self_tests::Schedule::default().set(every_days, 0)?;
        self.state.lock().unwrap().self_test_days = Some(every_days);
        Ok(said)
    }

    fn open_console(
        &self,
        cols: u16,
        rows: u16,
    ) -> Result<Box<dyn crate::consoles::Terminal>, String> {
        let (cols, rows) = paritasd::console::size(cols, rows);
        Ok(Box::new(crate::demo_console::DemoTerminal::new(cols, rows)))
    }

    fn transfers(&self) -> Result<paritasd::transfers::TransfersInfo, String> {
        Ok(self.transfers.info())
    }

    fn save_connection(&self, c: paritasd::transfers::Connection) -> Result<String, String> {
        self.transfers.save(c)
    }

    fn forget_connection(&self, name: &str) -> Result<String, String> {
        self.transfers.forget(name)
    }

    fn acme(&self) -> Result<paritasd::acme::AcmeInfo, String> {
        let state = self.state.lock().unwrap();
        let (settings, since) = match &state.acme {
            Some((s, since)) => (Some(s.clone()), since.elapsed()),
            None => (None, std::time::Duration::ZERO),
        };
        let working = settings.is_some() && since.as_secs() < 5;
        Ok(paritasd::acme::AcmeInfo {
            unavailable: None,
            last: (settings.is_some() && !working).then(|| paritasd::acme::Try {
                at: paritasd::check::now(),
                error: None,
            }),
            settings,
            working,
        })
    }

    fn set_acme(&self, mut settings: paritasd::acme::AcmeSettings) -> Result<String, String> {
        settings.check()?;
        if let Some((key, _)) = settings.access.iter().find(|(_, v)| v.is_empty()) {
            return Err(format!("give {key} a value"));
        }
        settings.access.values_mut().for_each(String::clear);
        let said = format!(
            "a certificate for {} is being gotten: it takes some minutes",
            settings.domain
        );
        self.state.lock().unwrap().acme = Some((settings, Instant::now()));
        Ok(said)
    }

    fn forget_acme(&self) -> Result<String, String> {
        match self.state.lock().unwrap().acme.take() {
            Some(_) => {
                Ok("the certificate is not renewed any more: it can be used until it ends".into())
            }
            None => Err("no certificate is gotten".into()),
        }
    }

    fn save_plan(&self, plan: paritasd::plans::Plan) -> Result<String, String> {
        self.transfers.save_plan(plan)
    }

    fn forget_plan(&self, name: &str) -> Result<String, String> {
        self.transfers.forget_plan(name)
    }

    fn run_plan(&self, name: &str) -> Result<String, String> {
        self.transfers.run_plan(&self.files.jobs, name)
    }

    fn make_transfer_key(&self) -> Result<String, String> {
        self.transfers.make_key()
    }

    fn identify_host(
        &self,
        _host: &str,
        _port: Option<u16>,
    ) -> Result<paritasd::transfers::HostKeys, String> {
        self.transfers.identify()
    }

    fn list_remote(
        &self,
        remote: paritasd::transfers::Remote,
        password: Option<String>,
        path: &str,
    ) -> Result<Vec<paritasd::transfers::RemoteEntry>, String> {
        self.transfers.list(remote, password.as_deref(), path)
    }

    fn start_transfer(&self, t: paritasd::transfers::Transfer) -> Result<String, String> {
        self.transfers.start(&self.files.jobs, t)
    }

    fn snapshots(&self, share: &str) -> Result<paritasd::snapshots::ShareSnapshots, String> {
        Ok(self.snapshots.info(share))
    }

    fn snapshots_act(
        &self,
        share: &str,
        action: &str,
        label: Option<String>,
        time: Option<u64>,
    ) -> Result<String, String> {
        self.snapshots.act(share, action, label, time)
    }

    fn checksums(&self) -> Result<paritasd::sums::SumsInfo, String> {
        Ok(self.sums.info())
    }

    fn checksums_act(
        &self,
        action: &str,
        every_days: Option<u32>,
        path: Option<String>,
    ) -> Result<String, String> {
        self.sums.act(action, every_days, path)
    }

    fn sas(&self) -> Result<paritasd::sas::SasInfo, String> {
        Ok(self.sas.info(!self.state.lock().unwrap().stopped))
    }

    fn take_sas_files(&self, folder: &str) -> Result<String, String> {
        self.sas.take(folder)
    }

    fn remove_sas_file(&self, name: &str) -> Result<String, String> {
        self.sas.remove(name)
    }

    fn update_sas_card(
        &self,
        slot: &str,
        firmware: &str,
        _bios: Option<String>,
    ) -> Result<String, String> {
        self.sas
            .update(!self.state.lock().unwrap().stopped, slot, firmware)
    }

    fn ups(&self) -> Result<paritasd::ups::UpsInfo, String> {
        Ok(self.ups.info())
    }

    fn set_ups(&self, settings: paritasd::ups::UpsSettings) -> Result<String, String> {
        self.ups.set(settings)
    }

    fn history(
        &self,
        range: paritasd::history::Range,
    ) -> Result<paritasd::history::HistoryInfo, String> {
        let started = !self.state.lock().unwrap().stopped;
        Ok(crate::demo_history::history(
            range,
            paritasd::notify::now(),
            started,
        ))
    }

    fn usage(&self) -> Result<paritasd::usage::UsageInfo, String> {
        // Docker's demo has none to tell of while it is off.
        let containers = self.docker_objects().map(|o| o.containers);
        let machines = self.vms()?.machines;
        Ok(crate::demo_usage::usage(
            paritasd::notify::now(),
            &containers.unwrap_or_default(),
            &machines,
        ))
    }

    fn mirror(&self, ask: paritasd::control::Request) -> Result<serde_json::Value, String> {
        let shares: Vec<String> = self.share_names().into_iter().collect();
        self.mirror.answer(ask, &shares)
    }

    fn spin_up(&self) -> Result<paritasd::spinup::SpinUpInfo, String> {
        let settings = self.spin_up.lock().unwrap().clone();
        let measured = settings.ups.then_some(113);
        let reckoned = settings.base + 3 * settings.spinning;
        Ok(paritasd::spinup::SpinUpInfo {
            spinning: 3,
            starting: 0,
            waiting: 0,
            watts: measured.unwrap_or(0).max(reckoned),
            most: settings.base + 5 * settings.spinning + settings.starting,
            measured,
            settings,
        })
    }

    fn set_spin_up(&self, settings: paritasd::spinup::SpinUpSettings) -> Result<String, String> {
        settings.check()?;
        *self.spin_up.lock().unwrap() = settings;
        Ok("saved: disks spin up as chosen".into())
    }

    fn allowlist(&self) -> Result<paritasd::allowlist::AllowlistInfo, String> {
        Ok(paritasd::allowlist::AllowlistInfo {
            settings: self.allowlist.lock().unwrap().clone(),
            here: vec!["192.168.1.0/24".into(), "2001:db8:12:34::/64".into()],
            refused: 17,
            ..Default::default()
        })
    }

    fn set_allowlist(
        &self,
        settings: paritasd::allowlist::AllowlistSettings,
    ) -> Result<String, String> {
        let on = settings.enabled;
        *self.allowlist.lock().unwrap() = settings;
        Ok(if on {
            "the allowlists are in use".into()
        } else {
            "the allowlists are off: everyone who finds the server can reach it".into()
        })
    }

    fn arrays(&self) -> Result<Vec<paritasd::arrays::ArrayInfo>, String> {
        let running = self.status()?;
        let members = match &running {
            Some(s) => s.members.clone(),
            None => self.stopped()?.map(|s| s.members).unwrap_or_default(),
        };
        let number = |m: &MemberStatus| m.name.strip_prefix("disk ")?.parse().ok();
        Ok(vec![paritasd::arrays::ArrayInfo {
            uuid: DEMO_UUID.into(),
            name: Some(self.array_name()),
            disks: members.iter().filter_map(number).collect(),
            connected: members.iter().filter(|m| m.disk.is_some()).count(),
            members: members.len(),
            served: running.is_some(),
            devices: members.iter().filter_map(|m| m.disk.clone()).collect(),
        }])
    }

    fn encryption(&self) -> Result<paritasd::crypt::EncryptionInfo, String> {
        if self.status()?.is_none() {
            return Err("the array is stopped: start it first".into());
        }
        Ok(self.encryption.info())
    }

    fn act_on_encryption(
        &self,
        act: paritasd::crypt::Act,
    ) -> Result<crate::EncryptionDone, String> {
        self.encryption.act(act)
    }

    fn pools(&self) -> Result<Vec<paritasd::pools::PoolStatus>, String> {
        if self.status()?.is_none() {
            return Err("the array is stopped: start it first".into());
        }
        Ok(self.pools.list(&self.pooled_shares()))
    }

    fn act_on_pool(&self, pool: &str, act: paritasd::pools::PoolAct) -> Result<String, String> {
        if matches!(act, paritasd::pools::PoolAct::Create { encrypt: true, .. })
            && !self.encryption.info().unlocked
        {
            return Err("encryption is not set up yet: choose a passphrase first".into());
        }
        let spares = self.disks()?;
        self.pools.act(pool, &act, &spares, &self.pooled_shares())
    }

    fn act_on_array(
        &self,
        action: &str,
        _array: &str,
        name: Option<String>,
    ) -> Result<String, String> {
        match (action, name) {
            ("rename", Some(name)) => {
                let was = self.array_name();
                *self.array_name.lock().unwrap() = Some(name.clone());
                Ok(format!("{was} is called {name} now"))
            }
            _ => Err("this demo has one array only".into()),
        }
    }

    fn remotes(&self) -> Result<paritasd::remotes::RemotesInfo, String> {
        Ok(self.remotes.info())
    }

    fn save_remote(
        &self,
        share: paritasd::remotes::RemoteShare,
        was: Option<String>,
    ) -> Result<String, String> {
        self.remotes.save(share, was.as_deref())
    }

    fn act_on_remote(
        &self,
        name: &str,
        action: paritasd::remotes::RemoteAction,
    ) -> Result<String, String> {
        self.remotes.act(name, &action)
    }

    fn wifi(&self) -> Result<paritasd::wifi::WifiInfo, String> {
        Ok(self.wifi.info())
    }

    fn wifi_scan(&self) -> Result<Vec<paritasd::wifi::HeardNetwork>, String> {
        Ok(crate::demo_wifi::heard())
    }

    fn act_on_wifi(&self, act: paritasd::wifi::WifiAct) -> Result<String, String> {
        self.wifi.act(act)
    }

    fn tailscale(&self) -> Result<paritasd::tailscale::TailscaleInfo, String> {
        Ok(self.tailscale.info())
    }

    fn set_tailscale(
        &self,
        settings: paritasd::tailscale::TailscaleSettings,
    ) -> Result<String, String> {
        self.tailscale.set(settings)
    }

    fn tailscale_login(&self, login: bool, key: Option<String>) -> Result<String, String> {
        self.tailscale.login(login, key)
    }

    fn packages(&self) -> Result<paritasd::packages::PackagesInfo, String> {
        Ok(self.vms.packages())
    }

    fn set_package(&self, name: &str, installed: bool) -> Result<String, String> {
        if installed {
            self.vms.install(name)
        } else {
            self.vms.uninstall(name)
        }
    }

    fn vms(&self) -> Result<paritasd::vms::VmsInfo, String> {
        Ok(self.vms.info())
    }

    fn set_vms(&self, enabled: Option<bool>, location: Option<String>) -> Result<String, String> {
        self.vms.set(enabled, location)
    }

    fn save_vm(&self, spec: paritasd::vms::VmSpec, new: bool) -> Result<String, String> {
        self.vms.save(spec, new)
    }

    fn remove_vm(&self, name: &str, disk: bool) -> Result<String, String> {
        self.vms.remove(name, disk)
    }

    fn vm_action(&self, name: &str, action: &str) -> Result<String, String> {
        self.vms.act(name, action)
    }

    fn vm_images(&self) -> Result<Vec<String>, String> {
        Ok(self.vms.images())
    }

    fn open_vm_screen(&self, name: &str) -> Result<Box<dyn crate::consoles::Terminal>, String> {
        self.vms.screen(name)
    }

    fn docker_objects(&self) -> Result<paritasd::docker_objects::DockerObjects, String> {
        self.docker.objects()
    }

    fn container_detail(
        &self,
        name: &str,
    ) -> Result<paritasd::docker_objects::ContainerDetail, String> {
        self.docker.detail(name)
    }

    fn container_action(&self, name: &str, action: &str) -> Result<String, String> {
        self.docker.container_action(name, action)
    }

    fn container_logs(&self, name: &str, lines: u32) -> Result<String, String> {
        self.docker.container_logs(name, lines)
    }

    fn create_network(
        &self,
        network: &paritasd::docker_objects::NewNetwork,
    ) -> Result<String, String> {
        self.docker.create_network(network)
    }

    fn remove_network(&self, name: &str) -> Result<String, String> {
        self.docker.remove_network(name)
    }

    fn create_volume(&self, name: &str) -> Result<String, String> {
        self.docker.create_volume(name)
    }

    fn remove_volume(&self, name: &str) -> Result<String, String> {
        self.docker.remove_volume(name)
    }

    fn docker_images(&self) -> Result<paritasd::docker_images::DockerImages, String> {
        self.docker.images()
    }

    fn remove_image(&self, id: &str) -> Result<String, String> {
        self.docker.remove_image(id)
    }

    fn prune_images(&self, all: bool) -> Result<String, String> {
        self.docker.prune_images(all)
    }

    fn open_container_console(
        &self,
        name: &str,
        root: bool,
        cols: u16,
        rows: u16,
    ) -> Result<Box<dyn crate::consoles::Terminal>, String> {
        let c = self.docker.detail(name)?;
        if c.state != "running" {
            return Err(format!(
                "{name} is not running ({}): start it first",
                c.state
            ));
        }
        let (cols, rows) = paritasd::console::size(cols, rows);
        let user = if root { "root" } else { "app" };
        let prompt = format!("{user}@{}:/$ ", &c.id[..12.min(c.id.len())]);
        Ok(Box::new(crate::demo_console::DemoTerminal::in_container(
            prompt, cols, rows,
        )))
    }

    fn confirm_network(&self) -> Result<String, String> {
        self.system()?;
        self.state
            .lock()
            .unwrap()
            .pending_network
            .take()
            .map(|_| "the network settings are kept".to_string())
            .ok_or_else(|| "no network change is waiting to be confirmed".to_string())
    }

    fn revert_network(&self) -> Result<String, String> {
        self.system()?;
        let mut state = self.state.lock().unwrap();
        let p = state
            .pending_network
            .take()
            .ok_or("no network change is waiting to be confirmed")?;
        let mut back = state.system.clone().unwrap_or_else(initial_system);
        back.network = p.old;
        state.system = Some(back);
        Ok("the network settings went back".into())
    }

    fn set_clock(&self, time: u64) -> Result<String, String> {
        if !paritasd::system::CLOCK_RANGE.contains(&time) {
            return Err(format!("{time} is not a time to set the clock to"));
        }
        self.state.lock().unwrap().clock_offset =
            Some(time as i64 - paritasd::notify::now() as i64);
        Ok(format!(
            "clock set to {} (demo: the real clock is not changed)",
            paritasd::notify::format_time(time)
        ))
    }

    fn set_root_password(&self, password: &str) -> Result<String, String> {
        if password.chars().count() < 8 || password.contains(['\n', '\r', '\0', ':']) {
            return Err(
                "the password must be at least 8 characters, on one line, without :".into(),
            );
        }
        self.state.lock().unwrap().root_password = true;
        Ok("root's password set".into())
    }

    fn notifications(&self) -> Result<NotificationList, String> {
        let mut state = self.state.lock().unwrap();
        settle_tests(&mut state);
        let list = state
            .notifications
            .get_or_insert_with(initial_notifications);
        Ok(NotificationList {
            unread: list.iter().filter(|n| !n.read).count(),
            notifications: list.iter().rev().cloned().collect(),
        })
    }

    fn read_notifications(&self, ids: Option<Vec<u64>>) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        let mut n = 0;
        for x in state
            .notifications
            .get_or_insert_with(initial_notifications)
        {
            if !x.read && ids.as_ref().is_none_or(|ids| ids.contains(&x.id)) {
                x.read = true;
                n += 1;
            }
        }
        Ok(format!(
            "{n} notification{} marked read",
            if n == 1 { "" } else { "s" }
        ))
    }

    fn clear_notifications(&self) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        let n = state
            .notifications
            .replace(Vec::new())
            .unwrap_or_else(initial_notifications)
            .len();
        Ok(format!(
            "{n} notification{} cleared",
            if n == 1 { "" } else { "s" }
        ))
    }

    fn web_prefs(&self) -> Result<paritasd::prefs::WebPrefs, String> {
        Ok(self.prefs.get())
    }

    fn set_web_prefs(
        &self,
        prefs: paritasd::prefs::WebPrefs,
    ) -> Result<paritasd::prefs::WebPrefs, String> {
        self.prefs.set(prefs)
    }

    fn notify_settings(&self) -> Result<NotifyInfo, String> {
        let state = self.state.lock().unwrap();
        Ok(NotifyInfo {
            settings: state
                .notify
                .clone()
                .unwrap_or_else(initial_notify)
                .redacted(),
            deliveries: state.deliveries.clone(),
        })
    }

    fn set_notify_settings(&self, settings: Settings) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        let old = state.notify.clone().unwrap_or_else(initial_notify);
        let new = settings.with_secrets_of(&old)?;
        new.check()?;
        let labels: Vec<String> = new
            .email
            .iter()
            .map(|_| "email".to_owned())
            .chain(new.push.iter().map(|p| p.service.label()))
            .collect();
        state.deliveries.retain(|d| labels.contains(&d.destination));
        state.notify = Some(new);
        Ok("notification settings saved".into())
    }

    fn test_notify(&self, settings: Option<Settings>) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        let old = state.notify.clone().unwrap_or_else(initial_notify);
        let settings = match settings {
            Some(s) => s.with_secrets_of(&old)?,
            None => old,
        };
        settings.check()?;
        let labels: Vec<String> = settings
            .email
            .iter()
            .map(|_| "email".to_owned())
            .chain(settings.push.iter().map(|p| p.service.label()))
            .collect();
        if labels.is_empty() {
            return Err("nowhere to send to: set up email or a push service first".into());
        }
        let now = paritasd::notify::now();
        for label in &labels {
            state.deliveries.retain(|d| &d.destination != label);
            state.deliveries.push(Delivery {
                destination: label.clone(),
                time: now,
                error: None,
                ..Delivery::default()
            });
        }
        Ok(format!(
            "test sent to {} (demo: nothing is sent)",
            labels.join(", ")
        ))
    }

    fn stick(&self) -> Result<paritasd::stick::StickStatus, String> {
        use paritasd::stick::{BACKUP_DIR, Backup, StickStatus};
        let state = self.state.lock().unwrap();
        let mut times: Vec<u64> = state.stick_backups.clone();
        times.sort_unstable_by(|a, b| b.cmp(a));
        Ok(StickStatus {
            present: true,
            device: Some("/dev/sdm1".into()),
            disk: Some("/dev/sdm".into()),
            disk_bytes: 15_728_640_000,
            model: Some("Demo USB Flash Disk".into()),
            serial: Some("DEMOSTICK0001".into()),
            transport: Some("usb".into()),
            link_mbps: Some(480),
            read_only: false,
            bytes: 15_500_000_000,
            free: 14_870_000_000,
            io_errors: Some(0),
            written: Some(38_400_000),
            backups: times
                .into_iter()
                .map(|t| Backup {
                    path: format!("/mnt/disk1/{BACKUP_DIR}/stick-{t}.tar").into(),
                    time: t,
                    bytes: 412_160,
                    copies: (2..=3)
                        .map(|d| format!("/mnt/disk{d}/{BACKUP_DIR}/stick-{t}.tar").into())
                        .collect(),
                })
                .collect(),
            unconfigured: false,
            copy: state.stick_copy.as_ref().map(|(disk, since)| {
                const TOTAL: u64 = 3_200_000_000;
                let done = since.elapsed().as_millis() as u64 * (TOTAL / 12_000);
                paritasd::stick_copy::CopyStatus {
                    disk: disk.clone(),
                    doing: if done < TOTAL / 2 {
                        "Copying"
                    } else {
                        "Reading it back"
                    }
                    .into(),
                    done: done.min(TOTAL),
                    total: TOTAL,
                    finished: (done >= TOTAL).then(paritasd::notify::now),
                    problem: None,
                }
            }),
        })
    }

    fn copy_stick(
        &self,
        disk: &Path,
        confirm: &str,
        serial: Option<&str>,
    ) -> Result<String, String> {
        if Path::new(confirm) != disk {
            return Err(format!(
                "type the disk's name ({}) to confirm",
                disk.display()
            ));
        }
        let disks = self.disks()?;
        let info = disks
            .iter()
            .find(|d| d.path == disk)
            .ok_or_else(|| format!("{} is not an unassigned disk", disk.display()))?;
        if let Some(why) = paritasd::erase::another_disk(info, serial) {
            return Err(why);
        }
        if let DiskContents::InUse { why } | DiskContents::Unreadable { why } = &info.contents {
            return Err(format!("{}: {why}", disk.display()));
        }
        if let Some(why) = paritasd::stick_copy::too_small(disk, info.bytes, 1_600_000_000) {
            return Err(why);
        }
        let what = [info.model.as_deref(), info.serial.as_deref()];
        let what: Vec<&str> = what.into_iter().flatten().collect();
        let what = format!("{} ({})", disk.display(), what.join(", "));
        let said = format!("the boot drive is being copied to {what}, in the background");
        self.state.lock().unwrap().stick_copy = Some((what, Instant::now()));
        Ok(said)
    }

    fn backup_stick(&self) -> Result<String, String> {
        let now = paritasd::notify::now();
        self.state.lock().unwrap().stick_backups.push(now);
        Ok(format!(
            "the stick's settings were backed up to /mnt/disk1/{}/stick-{now}.tar (demo: nothing \
             was written)",
            paritasd::stick::BACKUP_DIR
        ))
    }

    fn check_filesystem(
        &self,
        member: &str,
        repair: bool,
        _drop_log: bool,
    ) -> Result<String, String> {
        let status = self.status()?.ok_or(paritasd::control::ARRAY_STOPPED)?;
        let device = status
            .devices
            .iter()
            .find(|d| d.name == member)
            .ok_or_else(|| format!("{member} is not served"))?;
        if device.filesystem.is_none() {
            return Err(format!("no filesystem was found on {member}"));
        }
        let mut state = self.state.lock().unwrap();
        state
            .fs_checks
            .insert(member.into(), (repair, Instant::now()));
        Ok(format!(
            "the filesystem on {member} is being {}; its files are not in the shares until that \
             is done",
            if repair { "repaired" } else { "checked" }
        ))
    }

    fn rename_share(&self, name: &str, to: &str) -> Result<String, String> {
        paritasd::shares::check_name(to)?;
        let mut state = self.state.lock().unwrap();
        let shares = state.shares.get_or_insert_with(initial_shares);
        if shares.iter().any(|(c, _)| c.name == to) {
            return Err(format!("there is a share {to} already"));
        }
        let Some((config, _)) = shares.iter_mut().find(|(c, _)| c.name == name) else {
            return Err(format!("there is no share {name}"));
        };
        config.name = to.into();
        Ok(format!("share {name} is {to} now"))
    }

    fn restore_stick(
        &self,
        path: &std::path::Path,
        parts: Vec<paritasd::stick::Part>,
    ) -> Result<String, String> {
        if !parts.is_empty() {
            let names: Vec<&str> = parts.iter().map(|p| p.name()).collect();
            return Ok(format!(
                "the settings for {} were restored from {} (demo: nothing was changed)",
                names.join(" and "),
                path.display()
            ));
        }
        Ok(format!(
            "the stick's settings were restored from {} (demo: nothing was changed): restart \
             the system to use them",
            path.display()
        ))
    }

    fn restart(&self) -> Result<String, String> {
        Ok("the system is restarting (demo: it is not)".into())
    }

    fn turn_off(&self) -> Result<String, String> {
        Ok("the system is turning off (demo: it is not)".into())
    }

    fn update(&self) -> Result<paritasd::update::UpdateStatus, String> {
        let next = self.next.lock().unwrap().clone();
        Ok(paritasd::update::UpdateStatus {
            unsupported: None,
            running: DEMO_RUNNING.into(),
            booted_from: paritasd::update::SYSTEM.into(),
            newer: next.is_none().then(|| "0.2.0".into()),
            restart_needed: next.is_some(),
            installed_unsigned: false,
            running_unsigned: false,
            installed: Some(next.clone().unwrap_or_else(|| DEMO_RUNNING.into())),
            previous: Some(
                if next.is_some() {
                    DEMO_RUNNING
                } else {
                    DEMO_PREVIOUS
                }
                .into(),
            ),
            free: 14 << 30,
            bytes: 15 << 30,
            job: self.updater.job(),
        })
    }

    fn releases(&self) -> Result<Vec<paritasd::update::Release>, String> {
        let release = |version: &str, published: &str, prerelease: bool, notes: &str| {
            paritasd::update::Release {
                version: version.into(),
                name: format!("Paritas {version}"),
                notes: notes.into(),
                published: published.into(),
                prerelease,
                zip_url: Some(format!("https://example.invalid/paritas-{version}.zip")),
                zip_size: 420 << 20,
                newer: paritasd::update::compare_versions(version, DEMO_RUNNING)
                    == std::cmp::Ordering::Greater,
            }
        };
        Ok(vec![
            release(
                "0.3.0-rc.1",
                "2026-12-20T10:00:00Z",
                true,
                "A test release of 0.3.0.",
            ),
            release(
                "0.2.0",
                "2026-12-15T10:00:00Z",
                false,
                "## Changes\n\n- Updates from the web page.\n- Disks that come back are taken back at once.",
            ),
            release(
                DEMO_RUNNING,
                "2026-12-01T10:00:00Z",
                false,
                "The first release.",
            ),
        ])
    }

    fn install_update(
        &self,
        version: Option<String>,
        file: Option<std::path::PathBuf>,
        allow_unsigned: bool,
    ) -> Result<String, String> {
        if allow_unsigned && file.is_none() {
            return Err("only a file can be installed unsigned, never a download".into());
        }
        let what = match (&version, &file) {
            (Some(v), _) => v.clone(),
            (None, Some(f)) => f
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            (None, None) => return Err("give a version or a file".into()),
        };
        if version.is_some()
            && !self
                .releases()?
                .iter()
                .any(|r| Some(&r.version) == version.as_ref())
        {
            return Err(format!("no release {what} is published"));
        }
        if let Some(f) = &file {
            let _ = std::fs::remove_file(f);
        }
        self.updater.begin(&what)?;
        let installed = version.unwrap_or_else(|| "0.2.0".into());
        let message = format!(
            "Paritas {installed} is on the stick: it starts at the next restart; {DEMO_RUNNING}              is kept to start instead if it fails (demo: nothing was changed)"
        );
        self.updater.end(&Ok(message));
        *self.next.lock().unwrap() = Some(installed);
        Ok(format!("installing {what} in the background"))
    }

    fn set_spin_down(&self, disks: Vec<String>, minutes: Option<u32>) -> Result<String, String> {
        let names = disks
            .iter()
            .map(|d| paritasd::names::parse_member(d).map(paritasd::names::member_name))
            .collect::<Result<Vec<_>, _>>()?;
        self.spin.set(&names, minutes)
    }

    fn logs(&self) -> Result<Vec<paritasd::logs::LogFile>, String> {
        Ok(DEMO_LOGS
            .iter()
            .map(|(name, boot, text)| paritasd::logs::LogFile {
                name: (*name).into(),
                boot: (*boot).into(),
                whole: false,
                bytes: text.len() as u64,
                this_boot: false,
            })
            .collect())
    }

    fn log_file(&self, name: &str) -> Result<Vec<u8>, String> {
        DEMO_LOGS
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|(_, _, text)| text.as_bytes().to_vec())
            .ok_or_else(|| format!("{name}: no such log"))
    }

    fn hardware(&self) -> Result<paritasd::hardware::Hardware, String> {
        Ok(crate::demo_hardware::hardware())
    }

    fn undelete(&self, filter: &str) -> Result<paritasd::undelete::UndeletePage, String> {
        Ok(self.undelete.page(filter))
    }

    fn undelete_act(&self, act: paritasd::undelete::Act) -> Result<String, String> {
        self.undelete.act(act)
    }

    fn doubles(&self, action: &str) -> Result<paritasd::control::DoublesInfo, String> {
        if self.status()?.is_none() {
            return Err("the array is stopped".into());
        }
        let mut state = self.state.lock().unwrap();
        if action != "show" {
            state.doubles = Some((Instant::now(), action == "clean"));
        }
        let mut info = paritasd::control::DoublesInfo::default();
        let Some((since, cleaning)) = state.doubles else {
            return Ok(info);
        };
        info.cleaning = cleaning;
        info.running = since.elapsed() < std::time::Duration::from_secs(2);
        if info.running {
            return Ok(info);
        }
        info.whole = true;
        info.different = 1;
        info.files =
            vec!["media/music/list.m3u: disk1 (the one in the share) and disk2, different".into()];
        if cleaning && !state.doubles_removed {
            state.doubles_removed = true;
            (info.removed, info.freed) = (1, 1_430_000_000);
        } else if !state.doubles_removed {
            info.same = 1;
            info.files
                .insert(0, "media/films/harbour.mkv: disk1 and disk3, alike".into());
        }
        Ok(info)
    }

    fn open_files(&self) -> Result<paritasd::open_files::OpenFiles, String> {
        if self.status()?.is_none() {
            return Ok(Default::default());
        }
        Ok(crate::demo_hardware::open_files())
    }

    fn drives(&self) -> Result<paritasd::topology::Topology, String> {
        let about = |m: &MemberStatus| {
            let model = m.health.as_ref().and_then(|h| h.model.clone());
            Some((m.disk.clone()?, m.bytes, model))
        };
        let mut disks = Vec::new();
        if let Ok(Some(status)) = self.status() {
            disks.extend(status.members.iter().filter_map(about));
            let cache = status.cache.and_then(|c| c.disk);
            disks.extend(cache.map(|d| (d, TB / 2, Some("Demo SSD 500GB".into()))));
        }
        let others = self.disks()?.into_iter();
        disks.extend(others.map(|d| (d.path, d.bytes, d.model)));
        let stick = self.stick()?;
        disks.extend(
            stick
                .disk
                .map(|d| (d.into(), stick.disk_bytes, stick.model)),
        );
        Ok(crate::demo_hardware::drives(disks))
    }

    fn kernel_log(&self) -> Result<paritasd::hardware::KernelLog, String> {
        Ok(crate::demo_hardware::kernel_log(
            crate::demo_hardware::unix_now(),
        ))
    }

    fn diagnostics_local(&self) -> paritasd::diagnostics::Local {
        let hostname = self
            .system()
            .map(|s| s.settings.hostname)
            .unwrap_or_default();
        let log = self.current_log().unwrap_or_default();
        crate::demo_hardware::local(crate::demo_hardware::unix_now(), &hostname, &log)
    }

    fn current_log(&self) -> Result<String, String> {
        Ok(
            "2026-12-17T08:00:01+0000 systemd[1]: Started paritas.service - Paritas parity array.\n\
             2026-12-17T08:00:04+0000 paritas[812]: The array started\n"
                .into(),
        )
    }

    fn put_back_recycled(&self, share: &str, items: Vec<String>) -> Result<String, String> {
        self.files.put_back(share, &items)
    }

    fn empty_recycle_bin(&self, share: &str) -> Result<String, String> {
        self.files.empty_bin(share)
    }

    fn measure_shares(&self, shares: Vec<String>) -> Result<String, String> {
        let all: Vec<String> = self
            .shares()?
            .ok_or(paritasd::control::ARRAY_STOPPED)?
            .into_iter()
            .map(|s| s.config.name)
            .collect();
        if let Some(unknown) = shares.iter().find(|s| !all.contains(s)) {
            return Err(format!("there is no share {unknown}"));
        }
        let mut state = self.state.lock().unwrap();
        for share in if shares.is_empty() { all } else { shares } {
            state.counted.insert(share, Instant::now());
        }
        Ok("counting what the shares hold".into())
    }

    fn spin_down_now(&self, disks: Vec<String>) -> Result<String, String> {
        if disks.is_empty() {
            return Err("name the disks to spin down".into());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut names = Vec::new();
        for d in &disks {
            let name = paritasd::names::member_name(paritasd::names::parse_member(d)?);
            self.spun_down.lock().unwrap().insert(name.clone(), now);
            names.push(name);
        }
        Ok(format!("{} spun down", paritasd::names::list(&names)))
    }

    fn roll_back_update(&self) -> Result<String, String> {
        let mut next = self.next.lock().unwrap();
        let to = if next.is_some() {
            DEMO_RUNNING
        } else {
            DEMO_PREVIOUS
        };
        *next = (next.is_none()).then(|| DEMO_PREVIOUS.to_string());
        Ok(format!(
            "{to} is the version that starts now: restart the system to use it (demo: nothing was changed)"
        ))
    }

    fn upload_dir(&self) -> Option<std::path::PathBuf> {
        let dir = std::env::temp_dir().join(format!("paritas-demo-upload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }

    fn stick_archive(&self) -> Result<Vec<u8>, String> {
        // A small archive of made-up settings.
        let dir = std::env::temp_dir().join(format!("paritas-demo-stick-{}", std::process::id()));
        let config = dir.join("config");
        let made = (|| -> std::io::Result<Vec<u8>> {
            std::fs::create_dir_all(config.join("paritas"))?;
            std::fs::write(config.join("hostname"), "paritas-demo\n")?;
            std::fs::write(config.join("timezone"), "Europe/London\n")?;
            std::fs::write(config.join("paritas/shares.json"), "{\"shares\":[]}\n")?;
            paritasd::stick::archive(&config, "config")
        })();
        let _ = std::fs::remove_dir_all(&dir);
        made.map_err(|e| e.to_string())
    }

    fn disk_detail(&self, member: &str) -> Result<DiskDetail, String> {
        let name = member_name(parse_member(member)?);
        let status = self
            .status()?
            .ok_or("the demo array is stopped: start it to see its disks")?;
        let m = status
            .members
            .into_iter()
            .find(|m| m.name == name)
            .ok_or_else(|| format!("the array has no {name}"))?;
        let mut state = self.state.lock().unwrap();
        settle_tests(&mut state);
        let readable = m
            .health
            .as_ref()
            .filter(|h| !matches!(h.state, HealthState::Unavailable));
        let history = readable.map(|h| demo_history(&name, h)).unwrap_or_default();
        let running = state.tests.get(&name);
        let self_tests = match (&m.disk, readable) {
            (None, _) => SelfTests {
                note: Some("the disk is not present".into()),
                ..SelfTests::default()
            },
            (Some(_), None) => SelfTests {
                note: m.health.as_ref().and_then(|h| h.note.clone()),
                ..SelfTests::default()
            },
            (Some(_), Some(h)) if h.state == HealthState::Standby && running.is_none() => {
                SelfTests {
                    note: Some("spun down; not woken to read it".into()),
                    ..SelfTests::default()
                }
            }
            (Some(_), Some(h)) => {
                let hours = h.power_on_hours.unwrap_or(0);
                let entry = |kind: &str, status: &str, passed, back: u64| SelfTestEntry {
                    kind: kind.into(),
                    status: status.into(),
                    passed: Some(passed),
                    hours: Some(hours.saturating_sub(back)),
                    lba: None,
                };
                let mut log: Vec<SelfTestEntry> = state
                    .tests_done
                    .get(&name)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|mut e| {
                        e.hours = Some(hours);
                        e
                    })
                    .collect();
                log.push(entry("Short offline", "Completed without error", true, 168));
                log.push(entry(
                    "Extended offline",
                    "Completed without error",
                    true,
                    720,
                ));
                SelfTests {
                    supported: true,
                    running: running.map(|(test, at)| {
                        let done = at.elapsed().as_secs_f64() / test_length(*test).as_secs_f64();
                        // Disks tell what is left in steps of 10%.
                        (((1.0 - done) * 10.0).ceil() as u64 * 10).clamp(10, 100)
                    }),
                    minutes: Some((2, 754)),
                    log,
                    note: None,
                }
            }
        };
        let health = m.health.map(|mut h| {
            if h.smart_passed.is_some() {
                h.attributes = demo_attributes(&h);
            }
            h
        });
        Ok(DiskDetail {
            name,
            disk: m.disk,
            about: m.about,
            // Warmer in the evening, and while parity was checked.
            temperatures: health
                .as_ref()
                .and_then(|h| Some((h.checked_at, h.temperature?)))
                .map(|(now, t)| {
                    (0..144u64)
                        .map(|i| {
                            let hour = i / 2 % 24;
                            let more = match hour {
                                17..=22 => 3,
                                9..=16 => 1,
                                _ => 0,
                            } + if (60..76).contains(&i) { 4 } else { 0 };
                            (now - (143 - i) * 1800, t - 2 + more)
                        })
                        .collect()
                })
                .unwrap_or_default(),
            health,
            history,
            self_tests,
        })
    }

    fn acknowledge_health(&self, member: &str, undo: bool) -> Result<String, String> {
        let name = paritasd::names::member_name(paritasd::names::parse_member(member)?);
        let status = self.status()?.ok_or("the array is stopped")?;
        let m = status
            .members
            .iter()
            .find(|m| m.name == name)
            .ok_or_else(|| format!("no member {name}"))?;
        let h = m
            .health
            .as_ref()
            .ok_or(format!("{name}: its health has not been read yet"))?;
        let mut state = self.state.lock().unwrap();
        if undo {
            state.acked.remove(&name);
            return Ok(format!(
                "{name}: acknowledgement forgotten; its counts warn again"
            ));
        }
        if paritasd::health::Acknowledged::of(h).is_none() {
            return Err(format!("{name}: no count to acknowledge"));
        }
        state.acked.insert(name.clone());
        Ok(format!(
            "{name}: counts acknowledged; they warn again if they grow"
        ))
    }

    fn self_test(&self, member: &str, test: SelfTest) -> Result<String, String> {
        let detail = self.disk_detail(member)?;
        let name = detail.name;
        if detail.disk.is_none() {
            return Err(format!("{name} is not present"));
        }
        if detail
            .health
            .as_ref()
            .is_none_or(|h| h.state == HealthState::Unavailable)
        {
            return Err(format!("{name}: the disk does not report SMART data"));
        }
        let mut state = self.state.lock().unwrap();
        if test == SelfTest::Abort {
            let Some((running, _)) = state.tests.remove(&name) else {
                return Err(format!("{name}: no self-test is running"));
            };
            state.tests_done.entry(name.clone()).or_default().insert(
                0,
                SelfTestEntry {
                    kind: test_kind(running).into(),
                    status: "Aborted by host".into(),
                    passed: None,
                    hours: None,
                    lba: None,
                },
            );
            return Ok(format!("{name}: self-test stopped"));
        }
        if state.tests.contains_key(&name) {
            return Err(format!(
                "{name}: a self-test is already running; stop it first"
            ));
        }
        state.tests.insert(name.clone(), (test, Instant::now()));
        Ok(format!(
            "{name}: {} self-test started; a notification tells how it ends (demo: in {} seconds)",
            test.name(),
            test_length(test).as_secs()
        ))
    }

    fn format(
        &self,
        member: &str,
        filesystem: &str,
        _erase: bool,
        encrypt: Option<bool>,
    ) -> Result<String, String> {
        if encrypt == Some(true) {
            return Err(
                "disk 1 is not encrypted: an array has all of its disks encrypted, or none".into(),
            );
        }
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        if !paritasd::fs::FILESYSTEMS.contains(&filesystem) {
            return Err(format!(
                "cannot make a {filesystem} filesystem: use xfs, btrfs or ext4"
            ));
        }
        let name = paritasd::names::member_name(paritasd::names::parse_member(member)?);
        let changed = state.changed_fs.get(&name).cloned();
        let held = match name.as_str() {
            _ if changed.is_some() => changed.clone().flatten(),
            "disk 4" => state.formatted.clone(),
            "disk 2" => Some("btrfs".into()),
            "disk 1" | "disk 3" => Some("xfs".into()),
            _ if name
                .strip_prefix("disk ")
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|n| n > 4 && n <= 4 + state.added.len()) =>
            {
                state.formatted_added.get(&name).cloned()
            }
            _ => return Err(format!("{name} is not served")),
        };
        if let Some(fs) = held {
            return Err(format!(
                "{name} already holds a {fs} filesystem; to format it anyway, erase it first"
            ));
        }
        if changed.is_some() {
            state
                .changed_fs
                .insert(name.clone(), Some(filesystem.into()));
        } else if name == "disk 4" {
            state.formatted = Some(filesystem.into());
        } else {
            state
                .formatted_added
                .insert(name.clone(), filesystem.into());
        }
        Ok(format!(
            "{name} formatted ({filesystem}) and mounted on /mnt/{}",
            name.replace(' ', "")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares() {
        let demo = Demo::new();
        let names = |d: &Demo| -> Vec<String> {
            d.shares()
                .unwrap()
                .unwrap()
                .into_iter()
                .map(|s| s.config.name)
                .collect()
        };
        assert_eq!(names(&demo), ["backup", "isos", "media"]);
        let backup = &demo.shares().unwrap().unwrap()[0];
        assert_eq!(backup.on_disks, ["disk 1", "disk 2"]);
        assert!(backup.space.unwrap().free > 0);
        assert!(
            demo.remove_share("media", false)
                .unwrap_err()
                .contains("not empty")
        );
        assert!(
            demo.save_share(ShareConfig {
                name: "a/b".into(),
                ..ShareConfig::default()
            })
            .is_err()
        );
        let new = ShareConfig {
            name: "docs".into(),
            disks: Some(vec![3]),
            ..ShareConfig::default()
        };
        assert!(demo.save_share(new).unwrap().contains("created"));
        assert_eq!(names(&demo), ["backup", "docs", "isos", "media"]);
        demo.remove_share("docs", false).unwrap();
        assert!(!names(&demo).contains(&"docs".to_owned()));
    }

    #[test]
    fn network_change_waits() {
        let demo = Demo::new();
        let on = |address: &str| Networks {
            main: Network::Static {
                interface: "enp2s0".into(),
                address: address.into(),
                gateway: None,
                dns: vec![],
            },
            vlans: vec![],
        };
        let fixed = on("192.168.1.50/24");
        let mut settings = demo.system().unwrap().settings;
        settings.network = fixed.clone();
        assert!(
            demo.set_system(settings.clone())
                .unwrap()
                .contains("confirm")
        );
        let waiting = demo.system().unwrap().pending_network.unwrap();
        assert_eq!((&waiting.old, &waiting.new), (&Networks::default(), &fixed));
        assert!(demo.confirm_network().is_ok());
        assert!(demo.system().unwrap().pending_network.is_none());
        assert!(demo.confirm_network().is_err(), "nothing waits");

        // A second change goes back to the first's settings, and undoing it
        // does.
        settings.network = Networks::default();
        demo.set_system(settings.clone()).unwrap();
        settings.timezone = "Europe/London".into();
        settings.network = on("192.168.1.60/24");
        demo.set_system(settings).unwrap();
        assert_eq!(demo.system().unwrap().pending_network.unwrap().old, fixed);
        demo.revert_network().unwrap();
        let info = demo.system().unwrap();
        assert_eq!(info.settings.network, fixed);
        assert_eq!(
            info.settings.timezone, "Europe/London",
            "only the network goes back"
        );

        // Not confirmed in time: undone.
        let mut settings = info.settings;
        settings.network = Networks::default();
        demo.set_system(settings).unwrap();
        demo.state
            .lock()
            .unwrap()
            .pending_network
            .as_mut()
            .unwrap()
            .until = 0;
        assert_eq!(demo.system().unwrap().settings.network, fixed);
    }

    #[test]
    fn users() {
        let demo = Demo::new();
        assert_eq!(demo.users().unwrap(), ["alice", "bob"]);
        assert!(demo.add_user("Carol", "pw").is_err());
        demo.add_user("carol", "pw").unwrap();
        assert!(demo.add_user("carol", "pw").is_err());
        let share = |d: &Demo, users: Vec<String>| {
            d.save_share(ShareConfig {
                name: "docs".into(),
                smb: SmbExport {
                    security: SmbSecurity::Private,
                    read: users,
                    ..SmbExport::default()
                },
                ..ShareConfig::default()
            })
        };
        assert!(
            share(&demo, vec!["dave".into()])
                .unwrap_err()
                .contains("no Paritas user")
        );
        share(&demo, vec!["carol".into()]).unwrap();
        demo.remove_user("bob").unwrap();
        let media = demo
            .shares()
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|s| s.config.name == "media");
        assert_eq!(
            media.unwrap().config.smb.write,
            ["alice"],
            "taken off the lists"
        );
    }

    #[test]
    fn format() {
        let demo = Demo::new();
        let disk4 = |d: &Demo| d.status().unwrap().unwrap().devices[3].clone();
        assert_eq!(disk4(&demo).filesystem, None);
        assert!(
            demo.format("disk1", "xfs", false, None)
                .unwrap_err()
                .contains("already holds")
        );
        assert!(demo.format("disk4", "ntfs", false, None).is_err());
        assert!(
            demo.format("disk4", "ext4", false, None)
                .unwrap()
                .contains("/mnt/disk4")
        );
        let d = disk4(&demo);
        assert_eq!(d.filesystem.as_deref(), Some("ext4"));
        assert!(d.space.unwrap().free > 0);
        assert!(
            demo.format("disk4", "xfs", false, None).is_err(),
            "only once"
        );
    }

    #[test]
    fn replace_and_stop() {
        let demo = Demo::new();
        let s = demo.status().unwrap().unwrap();
        assert_eq!(s.members[2].state, "missing");
        assert!(s.devices[2].emulated);
        assert!(
            demo.replace("disk3", Path::new("/dev/sdi"), false).is_err(),
            "not blank"
        );
        assert!(
            demo.replace("disk3", Path::new("/dev/sdh"), false).is_err(),
            "too small"
        );
        assert!(
            demo.replace("disk1", Path::new("/dev/sdg"), false).is_err(),
            "not missing"
        );
        demo.replace("disk3", Path::new("/dev/sdg"), false).unwrap();
        let s = demo.status().unwrap().unwrap();
        assert_eq!(s.members[2].state, "rebuilding");
        assert_eq!(s.rebuilding, ["disk 3"]);
        assert!(
            !demo
                .disks()
                .unwrap()
                .iter()
                .any(|d| d.path == Path::new("/dev/sdg"))
        );
        assert!(
            demo.replace("disk3", Path::new("/dev/sdg"), false).is_err(),
            "only once"
        );
        demo.stop().unwrap();
        assert_eq!(demo.status().unwrap(), None);
        assert!(demo.stop().is_err());
        let stopped = demo.stopped().unwrap().unwrap();
        assert_eq!(stopped.members[2].state, "rebuilding", "as it would start");
        demo.start(false).unwrap();
        assert!(demo.stopped().unwrap().is_none());
        assert!(demo.start(false).is_err(), "already running");
    }

    #[test]
    fn hot_swap() {
        let demo = Demo::new();
        let paths =
            |d: &Demo| -> Vec<PathBuf> { d.disks().unwrap().into_iter().map(|d| d.path).collect() };
        assert!(paths(&demo).contains(&PathBuf::from("/dev/sde")));
        assert!(demo.detach(Path::new("/dev/sdc")).is_err(), "an array disk");
        assert!(demo.detach(Path::new("/dev/nvme0n1")).is_err(), "in use");
        demo.rescan().unwrap();
        assert!(
            !paths(&demo).contains(&PathBuf::from("/dev/sdk")),
            "nothing new yet"
        );
        demo.detach(Path::new("/dev/sde")).unwrap();
        assert!(!paths(&demo).contains(&PathBuf::from("/dev/sde")));
        demo.rescan().unwrap();
        assert!(paths(&demo).contains(&PathBuf::from("/dev/sdk")));
        demo.replace("disk3", Path::new("/dev/sdk"), false).unwrap();
        assert!(!paths(&demo).contains(&PathBuf::from("/dev/sdk")));
    }
}
