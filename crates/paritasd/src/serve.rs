//! Serving the array's data slots as block devices, through ublk.
//!
//! Each data slot becomes `/dev/ublkb<N>` (device id = slot), whose reads
//! and writes go through [`Array::read`] and [`Array::write`], so parity is
//! kept up to date and a missing disk is emulated from parity.
//!
//! Each device has several queues, each served by its own thread. The
//! parity engine does blocking I/O to the member disks, so a queue thread
//! hands each request to a pool of worker threads, and completes it when a
//! worker signals the result through an eventfd read queued on the queue's
//! io_uring. Range locks inside the array keep requests that touch the same
//! parity apart; others proceed in parallel.
//!
//! Once the devices are up, each one holding a filesystem is mounted at
//! `/mnt/disk<N>` ([`crate::fs`]); one with nothing on it can be formatted
//! through the control API.
//!
//! While the devices are served, a maintenance thread runs pending
//! operations one region at a time and clears the dirty bits of idle
//! regions. Stopping unmounts the filesystems it mounted, and refuses while
//! one is busy, or a device is mounted elsewhere or held open by another
//! device (such as device-mapper), since stopping would fail its I/O.
//!
//! The control socket ([`crate::control`]) answers requests from the
//! `paritas` command meanwhile: status, replacing a disk, and stopping.
//!
//! [`daemon`] runs the whole server: it keeps the control socket open while
//! the array is stopped, reporting the array as found on the disks, and
//! starts it again when asked.

mod adding;
mod apart;
mod changing;
mod checksums;
mod converting;
mod counting;
mod doubles;
mod emptying;
mod erasing;
mod fsck;
mod growing;
mod locking;
mod mirroring;
mod mounting;
mod pooling;
mod recycling;
mod sending;
mod snapping;
mod sticking;
mod takeover;
mod undeleting;
mod whose;

use crate::array::check_replacement_disk;
use crate::control::{
    ARRAY_STOPPED, ArrayStatus, MemberStatus, Request, Response, Server, StoppedStatus,
};
use crate::device::BlockDevice;
use crate::names::capitalise as capitalise_first;
use crate::names::{member_name, parse_member};
use crate::runtime::{Array, SlotInfo};
use crate::shares::{Branch, ShareConfig, ShareStatus, SharesFile};
use crate::{Error, Result};
use libublk::ctrl::{UblkCtrl, UblkCtrlBuilder};
use libublk::io::{BufDescList, UblkDev, UblkIOCtx, UblkQueue};
use libublk::{BufDesc, UblkFlags, UblkIORes};
use paritas_core::recovery::Member;
use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Largest request the kernel sends, in bytes.
const IO_BUF_BYTES: u32 = 512 << 10;

/// Worker threads per queue: requests each queue runs at once.
const WORKERS: usize = 16;

/// Requests in flight per queue: as many as are run at once. Each has a
/// buffer of [`IO_BUF_BYTES`], which stays in memory once it was used, so
/// more would take memory only to wait; the kernel keeps the rest itself.
/// With 4 queues that is 32 MiB for each data disk; measured, a busy one takes
/// about 55 MB in all.
const QUEUE_DEPTH: u16 = WORKERS as u16;

/// How often idle regions are cleaned.
const CLEAN_INTERVAL: Duration = Duration::from_secs(2);

/// How long a stop request waits to hear whether the stop was refused.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// How to serve.
#[derive(Clone, Debug)]
pub struct ServeOptions {
    /// Queues per device (each with its own thread).
    pub queues: u16,
    /// Where to answer control requests, if anywhere.
    pub socket: Option<PathBuf>,
    /// Where to mount the devices' filesystems (as `disk1`, `disk2`, … in
    /// it, and shares in `user`), if anywhere.
    pub mount_root: Option<PathBuf>,
    /// The shares file.
    pub shares_file: PathBuf,
    /// Where Samba share definitions are written.
    pub smb_conf: PathBuf,
    /// Where NFS exports are written.
    pub exports: PathBuf,
    /// How often the disks' health is read; never if `None`.
    pub health_interval: Option<Duration>,
    /// Temperature limits for the health readings.
    pub limits: crate::health::Limits,
    /// The last health reading of each member, by name; kept across
    /// stops and starts.
    pub health: HealthCache,
    /// Where health readings are kept, per disk.
    pub health_log: Arc<crate::health::HealthLog>,
    /// Keeps and sends notifications.
    pub notifier: Arc<crate::notify::Notifier>,
    /// The disks whose self-test is being watched, to tell when it ends.
    pub self_tests: Arc<Mutex<std::collections::BTreeSet<PathBuf>>>,
    /// Parity checks run while serving: kept nowhere unless set.
    pub checks: Arc<crate::check::Checks>,
    /// The web page's preferences: kept nowhere unless set.
    pub prefs: Arc<crate::prefs::Prefs>,
    /// Health counts acknowledged per disk.
    pub acks: Arc<crate::health::Acknowledgements>,
    /// The update being made (see [`crate::update`]).
    pub updater: Arc<crate::update::Updater>,
    /// The data disk being emptied, if one is.
    pub emptying: Arc<crate::empty::Emptying>,
    /// The change of a member's disk, if one is under way.
    pub changes: Arc<crate::change::Changes>,
    /// Tells in time that the web page's certificate ends.
    pub certificate: Arc<crate::certificate::Watch>,
    /// When each disk tests itself.
    pub self_test_schedule: Arc<crate::self_tests::Schedule>,
    /// What is known of new releases (see [`crate::announce`]).
    pub announcer: Arc<crate::announce::Announcer>,
    /// The copy of the boot stick that is made, or was made last.
    pub stick_copy: Arc<crate::stick_copy::Copier>,
    /// Spins idle disks down (see [`crate::spindown`]).
    pub spin_down: Arc<crate::spindown::SpinDown>,
    /// How disks spin up (see [`crate::spinup`]).
    pub spin_up: Arc<crate::spinup::SpinUp>,
    /// Where the release list is fetched from.
    pub releases_url: String,
    /// The file browser's copies, moves and deletions.
    pub files: Arc<crate::files::FileJobs>,
    /// Data rebuilt from parity in doubt (see [`crate::suspect`]).
    pub suspects: Arc<crate::suspect::Suspects>,
    /// When the cache's disk was last told which space is unused.
    pub trims: Arc<crate::cache::Trims>,
    /// The data disks' filesystems at the last clean stop (see
    /// [`crate::elsewhere`]).
    pub signatures: Arc<crate::elsewhere::Signatures>,
    /// Docker and its Compose projects, run while the array is started.
    pub docker: Arc<crate::docker::Docker>,
    /// The virtual machines, run while the array is started.
    pub vms: Arc<crate::vms::Vms>,
    /// Held while either is being started or stopped with the array.
    pub guests: Arc<Mutex<()>>,
    /// The optional packages installed.
    pub packages: Arc<crate::packages::Packages>,
    /// Wi-Fi.
    pub wifi: Arc<crate::wifi::Wifi>,
    /// Tailscale, to reach the server from elsewhere.
    pub tailscale: Arc<crate::tailscale::Tailscale>,
    /// The shares of other computers that are mounted here.
    pub remotes: Arc<crate::remotes::Remotes>,
    /// Who may reach the server.
    pub allowlist: Arc<crate::allowlist::Allowlist>,
    /// Takes in the copies of other servers.
    pub receiving: Arc<crate::mirror_backup::receiving::Receiving>,
    /// Sends copies to other servers.
    pub sending: Arc<crate::mirror_backup::sending::Sending>,
    /// The web page's certificate, gotten and renewed.
    pub acme: Arc<crate::acme::Acme>,
    /// The checksums of the files on the data disks.
    pub sums: Arc<crate::sums::Sums>,
    /// The shares' snapshots made by hand, and those asked for.
    pub snapshots: Arc<crate::snapshots::Book>,
    /// The SAS cards.
    pub sas: Arc<crate::sas::Sas>,
    /// The UPS the server is plugged into.
    pub ups: Arc<crate::ups::Ups>,
    /// What the server was doing of late.
    pub history: Arc<crate::history::History>,
    /// What containers and virtual machines take.
    pub usage: Arc<crate::usage::Meter>,
    /// Copying files from and to other computers.
    pub transfers: Arc<crate::transfers::Transfers>,
    /// The cache's mover (see [`crate::cache`]).
    pub mover: Arc<crate::cache::Mover>,
}

/// The last health reading of each member, by name.
pub type HealthCache = Arc<Mutex<BTreeMap<String, crate::health::DiskHealth>>>;

impl Default for ServeOptions {
    fn default() -> ServeOptions {
        ServeOptions {
            queues: thread::available_parallelism().map_or(2, |n| n.get().min(4) as u16),
            socket: Some(crate::control::DEFAULT_SOCKET.into()),
            mount_root: Some(crate::fs::DEFAULT_MOUNT_ROOT.into()),
            shares_file: crate::shares::DEFAULT_CONFIG.into(),
            smb_conf: crate::exports::DEFAULT_SMB_CONF.into(),
            exports: crate::exports::DEFAULT_EXPORTS.into(),
            health_interval: Some(DEFAULT_HEALTH_INTERVAL),
            limits: crate::health::Limits::default(),
            health: HealthCache::default(),
            // Kept nowhere and sent nowhere unless set: `paritas serve`
            // sets them.
            health_log: Arc::new(crate::health::HealthLog::new(None)),
            notifier: crate::notify::Notifier::in_memory(),
            self_tests: Arc::default(),
            checks: Arc::new(crate::check::Checks::new(None)),
            prefs: Arc::default(),
            acks: Arc::default(),
            updater: Arc::default(),
            emptying: Arc::default(),
            changes: Arc::default(),
            certificate: Arc::default(),
            self_test_schedule: Arc::default(),
            announcer: Arc::default(),
            stick_copy: Arc::default(),
            spin_down: Arc::default(),
            spin_up: Arc::default(),
            releases_url: crate::update::RELEASES_URL.into(),
            files: Arc::default(),
            suspects: Arc::default(),
            trims: Arc::default(),
            signatures: Arc::default(),
            docker: Arc::default(),
            vms: Arc::default(),
            guests: Arc::default(),
            packages: Arc::default(),
            wifi: Arc::default(),
            tailscale: Arc::default(),
            remotes: Arc::default(),
            allowlist: Arc::default(),
            receiving: Arc::default(),
            sending: Arc::default(),
            acme: Arc::default(),
            ups: Arc::default(),
            history: Arc::default(),
            usage: Arc::default(),
            sas: Arc::default(),
            snapshots: Arc::default(),
            sums: Arc::default(),
            transfers: Arc::default(),
            mover: Arc::default(),
        }
    }
}

/// How often the disks' health is read by default.
pub const DEFAULT_HEALTH_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// Reads the health of `disks` (member name, disk) into the cache, keeping
/// the last reading of a disk that has spun down; adds it to the disk's
/// history, and tells of changes worth telling.
/// Reads the health of the disks in `disks` that are not in use by the
/// system (the boot stick is not worth it) and could be read.
fn unassigned_health(
    mut disks: Vec<crate::control::DiskInfo>,
    limits: &crate::health::Limits,
) -> Vec<crate::control::DiskInfo> {
    use crate::control::DiskContents;
    for d in &mut disks {
        if matches!(
            d.contents,
            DiskContents::InUse { .. } | DiskContents::Unreadable { .. }
        ) {
            continue;
        }
        let mut h = crate::health::read(&d.path, limits);
        h.attributes.clear();
        d.health = Some(h);
    }
    disks
}

/// Whether two health readings, by their serial numbers, are of the same
/// disk. A reading without one (a spun-down disk behind some bridges, or
/// one that hides it) is taken to be: nothing says otherwise.
fn same_disk(old: Option<&str>, new: Option<&str>) -> bool {
    match (old, new) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How the health of a disk outside the array is kept and told: by what is
/// written on it, as its device's name changes.
const OUTSIDE: &str = "unassigned disk ";

/// Reads the health of the disks not in the array (`in_use` are its own,
/// and the cache's), without waking any, and tells of one getting worse;
/// also the boot drive's, if it reports any.
#[cfg(target_os = "linux")]
fn read_other_health(in_use: &[PathBuf], options: &ServeOptions) {
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let in_use: Vec<PathBuf> = in_use.iter().map(|p| canonical(p)).collect();
    let mut seen = Vec::new();
    for disk in crate::scan::candidates().unwrap_or_default() {
        if in_use.contains(&canonical(&disk)) {
            continue;
        }
        let name = if crate::scan::is_boot_disk(&disk) {
            "boot drive".to_string()
        } else {
            let about = crate::control::DiskAbout::of(&disk);
            let words: Vec<String> = [about.model, about.serial].into_iter().flatten().collect();
            let words = if words.is_empty() {
                disk.display().to_string()
            } else {
                words.join(" ")
            };
            format!("{OUTSIDE}{words}")
        };
        seen.push(name.clone());
        read_disk_health(name, &disk, options);
    }
    // One that is gone is forgotten.
    options
        .health
        .lock()
        .unwrap()
        .retain(|name, _| !name.starts_with(OUTSIDE) || seen.contains(name));
}

#[cfg(not(target_os = "linux"))]
fn read_other_health(_: &[PathBuf], _: &ServeOptions) {}

fn read_health(disks: &[(String, PathBuf)], options: &ServeOptions) {
    for (name, path) in disks {
        read_disk_health(name.clone(), path, options);
    }
}

/// Reads the health of one disk, `name` (a member's, or `cache`), as
/// [`read_health`] does.
fn read_disk_health(name: String, path: &Path, options: &ServeOptions) {
    use crate::health::HealthState;
    {
        let mut new = crate::health::read(path, &options.limits);
        if let Err(e) = options.health_log.record(&new) {
            eprintln!("paritasd: cannot keep {name}'s health history: {e}");
        }
        options.acks.apply(&mut new);
        let mut cache = options.health.lock().unwrap();
        // A reading of another disk (the member was replaced) is no
        // reading of this one: not shown for it, nor compared with it.
        let old = cache
            .get(&name)
            .filter(|old| same_disk(old.serial.as_deref(), new.serial.as_deref()));
        let new = match (new.state, old) {
            // Spun down: keep what was last read, saying so.
            (HealthState::Standby, Some(old)) if old.state != HealthState::Unavailable => {
                let mut kept = old.clone();
                if kept.state == HealthState::Ok {
                    kept.state = HealthState::Standby;
                }
                kept.note = Some("spun down; showing the last reading".into());
                kept
            }
            _ => new,
        };
        let change = crate::notify::health_change(&name, old, &new);
        cache.insert(name, new);
        drop(cache);
        if let Some((level, subject, body)) = change {
            options.notifier.notify(level, subject, body);
        }
    }
}

/// Answers the file browser's requests (see [`crate::files`]); gives back
/// any other.
#[cfg(target_os = "linux")]
fn answer_files(
    options: &ServeOptions,
    req: Request,
) -> std::result::Result<Response, Box<Request>> {
    use crate::files;
    let req = match req {
        Request::FilesAs { user, ask } => {
            let for_one = matches!(
                *ask,
                Request::ListFiles { .. }
                    | Request::MakeFolder { .. }
                    | Request::RenameFile { .. }
                    | Request::FileOp { .. }
                    | Request::OpenFile { .. }
                    | Request::StartUpload { .. }
                    | Request::FinishUpload { .. }
                    | Request::AbortUpload { .. }
                    | Request::ResumeUpload { .. }
                    | Request::UndoFileJob { .. }
                    | Request::OpenZip { .. }
            );
            if !for_one {
                return Ok(Response::Error("not a request for one person".into()));
            }
            // Until it is answered: a job goes on with their rights in a
            // thread of its own.
            let _acting = match crate::acting::begin(&user) {
                Ok(acting) => acting,
                Err(why) => return Ok(Response::Error(why)),
            };
            return answer_files(options, *ask);
        }
        other => other,
    };
    let is_file_request = matches!(
        req,
        Request::FileRoots
            | Request::ListFiles { .. }
            | Request::MakeFolder { .. }
            | Request::RenameFile { .. }
            | Request::FileOp { .. }
            | Request::FileJobs
            | Request::CancelFileJob { .. }
            | Request::OpenFile { .. }
            | Request::StartUpload { .. }
            | Request::FinishUpload { .. }
            | Request::AbortUpload { .. }
            | Request::ResumeUpload { .. }
            | Request::UndoFileJob { .. }
            | Request::LocateFile { .. }
            | Request::OpenZip { .. }
            | Request::FetchUrl { .. }
    );
    if !is_file_request {
        return Err(Box::new(req));
    }
    let Some(root) = options.mount_root.as_deref() else {
        return Ok(Response::Error(
            "this server mounts no disks (started with --no-mount)".into(),
        ));
    };
    let done = |r: std::result::Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    let opened = |r: std::result::Result<(std::os::fd::OwnedFd, String, u64), String>| match r {
        Ok((fd, name, bytes)) => Response::Opened(crate::control::Opened {
            name,
            bytes,
            file: crate::control::PassedFile(Some(Arc::new(fd))),
        }),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::FileRoots => Response::FileRoots(files::roots(root)),
        Request::ListFiles { place, path } => match files::list(root, &place, &path) {
            Ok(l) => Response::Files(l),
            Err(e) => Response::Error(e),
        },
        Request::MakeFolder { place, path, name } => {
            done(files::make_folder(root, &place, &path, &name))
        }
        Request::RenameFile { place, path, name } => {
            done(files::rename(root, &options.files, &place, &path, &name))
        }
        Request::FileOp { op } => done(files::start_job(root, &options.files, op)),
        Request::FileJobs => Response::FileJobs(options.files.list()),
        Request::CancelFileJob { id } => done(options.files.cancel(id)),
        Request::OpenFile { place, path } => opened(files::open_file(root, &place, &path)),
        Request::StartUpload {
            place,
            path,
            name,
            bytes,
        } => opened(
            files::start_upload(root, &place, &path, &name, bytes).map(|(fd, temp)| {
                options.files.upload_seen(&place, &temp);
                (fd, temp, 0)
            }),
        ),
        Request::ResumeUpload { place, temp } => {
            opened(files::resume_upload(root, &place, &temp).map(|(fd, size)| {
                options.files.upload_seen(&place, &temp);
                (fd, temp.clone(), size)
            }))
        }
        Request::FinishUpload {
            place,
            temp,
            name,
            conflict,
        } => {
            let r = files::finish_upload(root, &place, &temp, &name, conflict);
            options.files.upload_ended(&place, &temp);
            done(r)
        }
        Request::AbortUpload { place, temp } => {
            options.files.upload_ended(&place, &temp);
            done(files::abort_upload(root, &place, &temp))
        }
        Request::UndoFileJob { id } => done(files::undo_job(root, &options.files, id)),
        Request::LocateFile { place, path } => match files::locate(root, &place, &path) {
            Ok(r) => Response::FileRoots(r),
            Err(e) => Response::Error(e),
        },
        Request::OpenZip { place, items } => {
            opened(files::open_zip(root, &place, &items).map(|(fd, name)| (fd, name, 0)))
        }
        Request::FetchUrl {
            place,
            path,
            url,
            conflict,
        } => done(files::start_fetch(
            root,
            &options.files,
            &place,
            &path,
            &url,
            conflict,
        )),
        _ => unreachable!("file requests only"),
    })
}

#[cfg(not(target_os = "linux"))]
fn answer_files(_: &ServeOptions, req: Request) -> std::result::Result<Response, Box<Request>> {
    Err(Box::new(req))
}

/// Mounts the filesystems on unassigned disk `disk`, one of `disks` (the
/// list the server reads) holding data, at `<mount root>/disks/<label>`, to
/// browse them.
#[cfg(target_os = "linux")]
fn mount_unassigned(
    options: &ServeOptions,
    disks: std::result::Result<Vec<crate::control::DiskInfo>, String>,
    disk: &Path,
) -> std::result::Result<String, String> {
    use crate::control::DiskContents;
    let root = options
        .mount_root
        .as_deref()
        .ok_or("this server mounts no disks (started with --no-mount)")?;
    let info = disks?
        .into_iter()
        .find(|d| d.path == disk)
        .ok_or_else(|| format!("{} is not an unassigned disk", disk.display()))?;
    match &info.contents {
        DiskContents::Data => {}
        DiskContents::InUse { why } => return Err(format!("{}: in use ({why})", disk.display())),
        DiskContents::Blank => return Err(format!("{}: blank: nothing to browse", disk.display())),
        _ => {
            return Err(format!(
                "{}: an array's disk: it is never mounted to browse",
                disk.display()
            ));
        }
    }
    let found = crate::files::mountable(disk);
    if found.is_empty() {
        return Err(format!(
            "{}: no filesystem found that can be browsed ({})",
            disk.display(),
            crate::files::MOUNTABLE
                .iter()
                .map(|(b, _)| *b)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let taken: Vec<String> = crate::files::roots(root)
        .into_iter()
        .map(|r| r.label)
        .collect();
    let mut mounted = Vec::new();
    for (dev, fs, label) in found {
        let base = crate::files::mount_name(label.as_deref(), &dev);
        let mut name = base.clone();
        let mut n = 1;
        while taken.contains(&name) || mounted.iter().any(|(m, _): &(String, String)| m == &name) {
            n += 1;
            name = format!("{base}-{n}");
        }
        let point = root.join(crate::files::UNASSIGNED_DIR).join(&name);
        // FAT, exFAT and NTFS have no owners: their files are root's and the
        // users group's, which may write to them.
        let mount_options = match fs.as_str() {
            "vfat" | "exfat" | "ntfs3" => {
                let gid = crate::exports::lookup_id("/etc/group", "users").unwrap_or(100);
                format!("noatime,uid=0,gid={gid},umask=0002")
            }
            _ => "noatime".to_string(),
        };
        crate::fs::mount_with(&dev, &point, &fs, &mount_options)
            .map_err(|e| format!("{}: {e}", dev.display()))?;
        if let Some(uuid) = crate::files::fs_uuid(&dev) {
            options.files.set_mounted(&uuid, true);
        }
        mounted.push((name, point.display().to_string()));
    }
    Ok(format!(
        "mounted at {}",
        mounted
            .into_iter()
            .map(|(_, p)| p)
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// Unmounts what [`mount_unassigned`] mounted from `disk`.
#[cfg(target_os = "linux")]
fn unmount_unassigned(options: &ServeOptions, disk: &Path) -> std::result::Result<String, String> {
    let root = options
        .mount_root
        .as_deref()
        .ok_or("this server mounts no disks (started with --no-mount)")?;
    let mounted: Vec<crate::files::FileRoot> = crate::files::roots(root)
        .into_iter()
        .filter(|r| r.place.starts_with("unassigned/") && r.disk.as_deref() == Some(disk))
        .collect();
    if mounted.is_empty() {
        return Err(format!("{} is not mounted to browse", disk.display()));
    }
    let mut points = Vec::new();
    for r in mounted {
        // What was deleted there leaves with the disk otherwise.
        crate::files::empty_trash(&r.path);
        if let Some(uuid) = r.device.as_deref().and_then(crate::files::fs_uuid) {
            options.files.set_mounted(&uuid, false);
        }
        points.push(r.path);
    }
    for p in &points {
        crate::fs::unmount(p).map_err(|e| {
            format!(
                "{}: {e} (close what uses its files, then try again)",
                p.display()
            )
        })?;
        let _ = std::fs::remove_dir(crate::shares::host_path(p));
    }
    Ok(format!("{} unmounted", disk.display()))
}

/// Writes disk image `path` of `place` onto unassigned disk `disk`, one
/// of `disks`: blank, or holding data that is not in use, and named again
/// in `confirm`.
#[cfg(target_os = "linux")]
fn write_image(
    options: &ServeOptions,
    disks: std::result::Result<Vec<crate::control::DiskInfo>, String>,
    place: &str,
    path: &str,
    disk: &Path,
    confirm: &str,
) -> std::result::Result<String, String> {
    use crate::control::DiskContents;
    let root = options
        .mount_root
        .as_deref()
        .ok_or("this server mounts no disks (started with --no-mount)")?;
    if confirm.trim() != disk.to_string_lossy() {
        return Err(format!(
            "type the disk's name ({}) to confirm: everything on it is replaced",
            disk.display()
        ));
    }
    let info = disks?
        .into_iter()
        .find(|d| d.path == disk)
        .ok_or_else(|| format!("{} is not an unassigned disk", disk.display()))?;
    match &info.contents {
        DiskContents::Blank | DiskContents::Data => {}
        DiskContents::InUse { why } => {
            return Err(format!(
                "{}: in use ({why}); unmount it first",
                disk.display()
            ));
        }
        _ => {
            return Err(format!(
                "{}: an array's disk: an image is never written to it",
                disk.display()
            ));
        }
    }
    crate::files::start_write(root, &options.files, place, path, disk, info.bytes)
}

#[cfg(not(target_os = "linux"))]
fn write_image(
    _: &ServeOptions,
    _: std::result::Result<Vec<crate::control::DiskInfo>, String>,
    _: &str,
    _: &str,
    _: &Path,
    _: &str,
) -> std::result::Result<String, String> {
    Err("images are written on Linux only".into())
}

/// Mounts again the disks mounted to browse when the server last ran, if
/// they are attached and still unassigned (`disks`).
#[cfg(target_os = "linux")]
fn mount_again(options: &ServeOptions, disks: &[crate::control::DiskInfo]) {
    let mut done = Vec::new();
    for uuid in options.files.mounts() {
        let Some(disk) = crate::files::by_uuid(&uuid).and_then(|d| crate::files::whole_disk(&d))
        else {
            continue;
        };
        if done.contains(&disk) {
            continue;
        }
        done.push(disk.clone());
        match mount_unassigned(options, Ok(disks.to_vec()), &disk) {
            Ok(m) => eprintln!("{}: {m} again, to browse", disk.display()),
            Err(e) => eprintln!("{}: not mounted again to browse: {e}", disk.display()),
        }
    }
}

/// The stick's settings folder, as the system sees it.
fn settings_folder() -> PathBuf {
    crate::stick::in_system(Path::new(crate::system::STICK))
}

/// Settles the settings' format at the start (see
/// [`crate::settings_format`]): told when they are a newer version's.
#[cfg(target_os = "linux")]
fn settle_settings(options: &ServeOptions) {
    match crate::settings_format::settle(&settings_folder()) {
        Ok(None) => {}
        Ok(Some(why)) => {
            eprintln!("{why}");
            options.notifier.notify(
                crate::notify::Level::Warning,
                "Settings from a newer version are not changed",
                format!("{why}."),
            );
        }
        Err(e) => eprintln!("the settings' format: {e}"),
    }
}

/// Undoes a network change not confirmed: one left by a server that
/// ended, then each whose time is up (see [`crate::system`]).
#[cfg(target_os = "linux")]
fn watch_network(options: &ServeOptions) {
    let notifier = options.notifier.clone();
    let tell = move |line: String| {
        eprintln!("{line}");
        notifier.notify(
            crate::notify::Level::Warning,
            "A network change was undone",
            &line,
        );
    };
    if let Some(line) = crate::system::settle_network() {
        tell(line);
    }
    let _ = thread::Builder::new()
        .name("paritas-network".into())
        .spawn(move || {
            loop {
                if let Some(line) = crate::system::network_due() {
                    tell(line);
                }
                thread::sleep(Duration::from_secs(1));
            }
        });
}

/// Has the web page's certificate renewed in time, if Paritas gets it. Also
/// while the array is stopped.
fn renew_certificate(options: &ServeOptions) {
    let (acme, packages) = (Arc::clone(&options.acme), Arc::clone(&options.packages));
    let notifier = Arc::clone(&options.notifier);
    let _ = thread::Builder::new()
        .name("paritas-renew".into())
        .spawn(move || {
            // Not while the network comes up.
            thread::sleep(Duration::from_secs(300));
            loop {
                let tell = crate::acme::teller(&notifier);
                acme.look(&packages, crate::notify::now(), tell);
                thread::sleep(Duration::from_secs(3600));
            }
        });
}

/// Keeps the file browser tidy in the background (see
/// [`crate::files::housekeeping`]), telling of disks unplugged while
/// mounted.
#[cfg(target_os = "linux")]
fn file_housekeeping(options: &ServeOptions) {
    let Some(root) = options.mount_root.clone() else {
        return;
    };
    let (far_root, far_files) = (root.clone(), options.files.clone());
    let _ = thread::Builder::new()
        .name("paritas-files-far".into())
        .spawn(move || {
            loop {
                crate::files::far_housekeeping(&far_root, &far_files);
                thread::sleep(Duration::from_secs(30));
            }
        });
    let files = options.files.clone();
    let notifier = options.notifier.clone();
    let _ = thread::Builder::new()
        .name("paritas-files-tidy".into())
        .spawn(move || {
            loop {
                for line in crate::files::housekeeping(&root, &files) {
                    eprintln!("{line}");
                    notifier.notify(
                        crate::notify::Level::Warning,
                        "A disk was unplugged while mounted",
                        &line,
                    );
                }
                thread::sleep(Duration::from_secs(30));
            }
        });
}

#[cfg(not(target_os = "linux"))]
fn mount_unassigned(
    _: &ServeOptions,
    _: std::result::Result<Vec<crate::control::DiskInfo>, String>,
    _: &Path,
) -> std::result::Result<String, String> {
    Err("disks are mounted on Linux only".into())
}

#[cfg(not(target_os = "linux"))]
fn unmount_unassigned(_: &ServeOptions, _: &Path) -> std::result::Result<String, String> {
    Err("disks are mounted on Linux only".into())
}

/// Answers the requests that need no array: notifications, and a member
/// disk's details and self-tests (`members` finds the members' disks).
/// Gives back any other request.
fn answer_common(
    options: &ServeOptions,
    members: &dyn Fn() -> Vec<(Member, PathBuf)>,
    req: Request,
) -> std::result::Result<Response, Box<Request>> {
    if req.changes_settings() {
        if let Err(why) = crate::settings_format::check(&settings_folder()) {
            return Ok(Response::Error(why));
        }
    }
    if let Request::CheckedSuspect { member } = &req {
        let name = match parse_member(member) {
            Ok(m) => member_name(m),
            Err(e) => return Ok(Response::Error(e)),
        };
        return Ok(if options.suspects.forget(&name) {
            Response::Done(format!(
                "{name}: its data rebuilt from parity in doubt is taken as checked"
            ))
        } else {
            Response::Error(format!("{name} has no data rebuilt from parity in doubt"))
        });
    }
    let req = match crate::notify::answer(&options.notifier, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match answer_files(options, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    if let Request::SetSelfTests { every_days } = req {
        return Ok(
            match options.self_test_schedule.set(every_days, now_secs()) {
                Ok(m) => Response::Done(m),
                Err(e) => Response::Error(e),
            },
        );
    }
    let terminal = match &req {
        Request::OpenConsole { cols, rows } => Some(crate::console::open(*cols, *rows)),
        Request::OpenContainerConsole {
            name,
            root,
            cols,
            rows,
        } => Some(
            options
                .docker
                .need_running(name)
                .and_then(|()| crate::console::open_in_container(name, *root, *cols, *rows)),
        ),
        _ => None,
    };
    if let Some(terminal) = terminal {
        return Ok(match terminal {
            Ok(fd) => Response::Opened(crate::control::Opened {
                name: "console".into(),
                bytes: 0,
                file: crate::control::PassedFile(Some(Arc::new(fd))),
            }),
            Err(why) => Response::Error(why),
        });
    }
    if let Request::OpenFiles = req {
        let root = options.mount_root.as_deref();
        return Ok(Response::OpenFiles(match root {
            Some(root) => crate::open_files::read(root),
            None => Default::default(),
        }));
    }
    let req = match crate::arrays::answer(&options.shares_file, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::docker::answer(&options.docker, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::vms::answer(&options.vms, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    #[cfg(target_os = "linux")]
    let req = match crate::transfers::answer(
        &options.transfers,
        &options.packages,
        &options.files,
        options.mount_root.as_deref(),
        req,
    ) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    // These two before the packages, some of which are theirs.
    let req = match crate::acme::answer(&options.acme, &options.packages, &options.notifier, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::mirror_backup::sending::answer(
        &options.sending,
        &options.packages,
        &options.files,
        &options.notifier,
        options.mount_root.as_deref(),
        req,
    ) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::mirror_backup::receiving::answer(
        &options.receiving,
        &options.packages,
        &options.tailscale,
        options.mount_root.as_deref(),
        req,
    ) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::wifi::answer(&options.wifi, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::tailscale::answer(&options.tailscale, &options.packages, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::remotes::answer(&options.remotes, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::allowlist::answer(&options.allowlist, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::sas::answer(&options.sas, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::ups::answer(&options.ups, &options.packages, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::usage::answer(&options.usage, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::history::answer(&options.history, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match crate::packages::answer(&options.packages, req) {
        Ok(answer) => return Ok(answer),
        Err(req) => *req,
    };
    let req = match req {
        Request::WebPrefs => return Ok(Response::WebPrefs(options.prefs.get())),
        Request::Stick => {
            return Ok(Response::Stick(crate::stick::StickStatus {
                copy: options.stick_copy.status(),
                ..crate::stick::status(options.mount_root.as_deref())
            }));
        }
        Request::BackupStick => {
            return Ok(match back_up_stick(options) {
                Ok(made) if made.is_empty() => Response::Done(
                    "the stick's settings have not changed since the last backup".into(),
                ),
                Ok(made) => Response::Done(format!(
                    "the stick's settings were backed up to {}",
                    made.iter()
                        .map(|b| b.path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                Err(e) => Response::Error(e),
            });
        }
        Request::RestoreStick { path, parts } => {
            let when = if !parts.is_empty() && parts.iter().all(|p| p.used_at_once()) {
                ""
            } else {
                ": restart the system to use them"
            };
            return Ok(match restore_stick(&path, &parts) {
                Ok(r) => Response::Done(format!(
                    "{} were restored from {} ({} file(s) written, {} removed){when}",
                    match &parts[..] {
                        [] => "the stick's settings".to_string(),
                        some => format!(
                            "the settings for {}",
                            crate::names::list(
                                &some
                                    .iter()
                                    .map(|p| p.name().to_string())
                                    .collect::<Vec<_>>()
                            )
                        ),
                    },
                    path.display(),
                    r.written,
                    r.removed
                )),
                Err(e) => Response::Error(e),
            });
        }
        Request::Update => return Ok(update_status(options)),
        Request::UpdateReleases => return Ok(releases(options)),
        Request::InstallUpdate {
            version,
            file,
            allow_unsigned,
        } => {
            return Ok(
                match install_update(options, version, file, allow_unsigned) {
                    Ok(m) => Response::Done(m),
                    Err(e) => Response::Error(e),
                },
            );
        }
        Request::RollBackUpdate => return Ok(roll_back_update()),
        Request::SetWebPrefs { prefs } => {
            return Ok(match options.prefs.set(prefs) {
                Ok(p) => {
                    options.notifier.set_fahrenheit(p.fahrenheit);
                    Response::WebPrefs(p)
                }
                Err(e) => Response::Error(e),
            });
        }
        req => req,
    };
    let disk_of = |member: &str| -> std::result::Result<(String, Option<PathBuf>), String> {
        let m = crate::names::parse_member(member)?;
        let found = members();
        if found.is_empty() {
            return Err("the array's disks were not found".into());
        }
        let path = found.into_iter().find(|(x, _)| *x == m).map(|(_, p)| p);
        Ok((member_name(m), path))
    };
    Ok(match req {
        Request::SpinUp => Response::SpinUp(Box::new(crate::spinup::gate().info())),
        Request::SetSpinUp { settings } => match options.spin_up.set(settings) {
            Ok(m) => Response::Done(m),
            Err(e) => Response::Error(e),
        },
        Request::SetSpinDown { disks, minutes } => {
            let names: std::result::Result<Vec<String>, String> = disks
                .iter()
                .map(|d| crate::names::parse_member(d).map(member_name))
                .collect();
            match names.and_then(|names| options.spin_down.set(&names, minutes)) {
                Ok(m) => Response::Done(m),
                Err(e) => Response::Error(e),
            }
        }
        Request::DiskDetail { member } => {
            let (name, disk) = match disk_of(&member) {
                Ok(x) => x,
                Err(e) => return Ok(Response::Error(e)),
            };
            let health = options.health.lock().unwrap().get(&name).cloned();
            let history = health
                .as_ref()
                .map(|h| options.health_log.read(h))
                .unwrap_or_default();
            let self_tests = match &disk {
                Some(d) => crate::health::self_tests(d, false),
                None => crate::health::SelfTests {
                    note: Some("the disk is not present".into()),
                    ..Default::default()
                },
            };
            Response::DiskDetail(crate::control::DiskDetail {
                about: disk.as_deref().map(crate::control::DiskAbout::of),
                name,
                disk,
                temperatures: health
                    .as_ref()
                    .map(|h| options.health_log.warmth(h))
                    .unwrap_or_default(),
                health,
                history,
                self_tests,
            })
        }
        Request::AcknowledgeHealth { member, undo } => {
            let name = match disk_of(&member) {
                Ok((name, _)) => name,
                Err(e) => return Ok(Response::Error(e)),
            };
            let mut cache = options.health.lock().unwrap();
            let Some(h) = cache.get_mut(&name) else {
                return Ok(Response::Error(format!(
                    "{name}: its health has not been read yet"
                )));
            };
            let Some(serial) = h.serial.clone() else {
                return Ok(Response::Error(format!(
                    "{name}: its serial number is not known, so an acknowledgement could not follow it"
                )));
            };
            if undo {
                if let Err(e) = options.acks.set(&serial, None) {
                    return Ok(Response::Error(e));
                }
                h.unacknowledge();
                return Ok(Response::Done(format!(
                    "{name}: acknowledgement forgotten; its counts warn again"
                )));
            }
            let Some(ack) = crate::health::Acknowledged::of(h) else {
                return Ok(Response::Error(format!("{name}: no count to acknowledge")));
            };
            if let Err(e) = options.acks.set(&serial, Some(ack.clone())) {
                return Ok(Response::Error(e));
            }
            ack.apply(h);
            Response::Done(format!(
                "{name}: counts acknowledged; they warn again if they grow"
            ))
        }
        Request::SelfTest { member, test } => {
            let (name, disk) = match disk_of(&member) {
                Ok((name, Some(disk))) => (name, disk),
                Ok((name, None)) => return Ok(Response::Error(format!("{name} is not present"))),
                Err(e) => return Ok(Response::Error(e)),
            };
            if let Err(e) = crate::health::start_self_test(&disk, test) {
                return Ok(Response::Error(format!("{name}: {e}")));
            }
            if test == crate::health::SelfTest::Abort {
                return Ok(Response::Done(format!("{name}: self-test stopped")));
            }
            watch_self_test(options, name.clone(), disk);
            Response::Done(format!(
                "{name}: {} self-test started; a notification tells how it ends",
                test.name()
            ))
        }
        other => return Err(Box::new(other)),
    })
}

/// Watches the self-test running on `disk` until it ends, then tells how
/// it went. One watcher per disk.
fn watch_self_test(options: &ServeOptions, name: String, disk: PathBuf) {
    use crate::notify::Level;
    if !options.self_tests.lock().unwrap().insert(disk.clone()) {
        return;
    }
    let watching = options.self_tests.clone();
    let notifier = options.notifier.clone();
    let key = disk.clone();
    let spawned = thread::Builder::new()
        .name("self-test".into())
        .spawn(move || {
            let started = Instant::now();
            // A test may take a moment to show as running.
            thread::sleep(Duration::from_secs(20));
            while started.elapsed() < Duration::from_secs(48 * 3600) {
                let t = crate::health::self_tests(&disk, false);
                if t.running.is_none() && t.note.is_none() {
                    break;
                }
                thread::sleep(Duration::from_secs(60));
            }
            let t = crate::health::self_tests(&disk, false);
            let who = {
                let mut c = name.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect::<String>())
                    .unwrap_or_default()
            };
            match t.log.first() {
                Some(e) if e.passed == Some(true) => {
                    notifier.notify(
                        Level::Info,
                        format!("{who}: self-test passed"),
                        format!("{}: {}", e.kind, e.status),
                    );
                }
                Some(e) if e.passed == Some(false) => notifier.notify(
                    Level::Alert,
                    format!("{who}: self-test failed"),
                    format!(
                        "{}: {}{}. Replace the disk soon.",
                        e.kind,
                        e.status,
                        e.lba
                            .map(|l| format!(" (first bad sector {l})"))
                            .unwrap_or_default()
                    ),
                ),
                Some(e) => notifier.notify(
                    Level::Info,
                    format!("{who}: self-test ended"),
                    format!("{}: {}", e.kind, e.status),
                ),
                None => notifier.notify(
                    Level::Warning,
                    format!("{who}: self-test result unknown"),
                    t.note
                        .unwrap_or_else(|| "the disk's self-test log is empty".into()),
                ),
            }
            watching.lock().unwrap().remove(&disk);
        });
    if spawned.is_err() {
        options.self_tests.lock().unwrap().remove(&key);
    }
}

/// What the maintenance loop and the control requests share.
struct Shared<'a> {
    /// The array that is served, or the first of several.
    main: Arc<whose::One>,
    /// The others that are served beside it.
    beside: std::sync::RwLock<Vec<Arc<whose::One>>>,
    /// The disks not in the array, as last found.
    disks: DiskCache<std::result::Result<Vec<crate::control::DiskInfo>, String>>,
    /// How the server was started; also what lasts across starts.
    options: &'a ServeOptions,
    /// Set to ask for a stop; cleared by the maintenance loop if refused.
    stop: &'a AtomicBool,
    /// Set to ask for a stop and for the server to end (Ctrl-C, SIGTERM,
    /// `paritas stop --exit`); cleared like `stop` if refused.
    exit: &'a AtomicBool,
    /// Why the last stop was refused.
    refused: Mutex<Option<String>>,
    /// Set once the maintenance loop has ended: the devices are stopping.
    finished: AtomicBool,
    /// Each served slot's device: see [`Self::devices`].
    devices: std::sync::RwLock<Vec<(usize, PathBuf)>>,
    /// Where filesystems are mounted, if they are.
    mount_root: Option<PathBuf>,
    /// What was found on each slot's device, and why mounting it failed.
    filesystems: Mutex<BTreeMap<usize, FsState>>,
    /// The slot being formatted, if any: stopping waits for it.
    formatting: Mutex<Option<usize>>,
    /// The shares file.
    shares_file: PathBuf,
    /// Why each share that failed to mount did. Held while shares are
    /// changed, so that changes do not interleave.
    share_errors: Mutex<BTreeMap<String, String>>,
    /// Where Samba share definitions are written.
    smb_conf: PathBuf,
    /// Where NFS exports are written.
    exports: PathBuf,
    /// The shares exported over SMB, as last written.
    smb_shares: Mutex<Vec<String>>,
    /// The cache's partition, once found, and why it is not mounted.
    cache_found: Mutex<(Option<PathBuf>, Option<String>)>,
    /// What is known of its two disks, if they mirror each other.
    mirror: Mutex<mirroring::Live>,
    /// What is known of the pools, by UUID.
    pools: Mutex<BTreeMap<String, pooling::Live>>,
    /// Held while `pools.json` is changed, and while a pool is.
    pools_file: Mutex<()>,
    pool_act: Mutex<()>,
    /// The bytes on the cache waiting to be moved to the array, and when
    /// they were counted.
    cache_unprotected: Mutex<Option<(Instant, u64)>>,
    /// Set to have the mover run now.
    mover_wanted: AtomicBool,
    /// Held while files are moved between disks: by the mover for its whole
    /// run, and by the emptying of a disk for each file.
    moving: Mutex<()>,
    /// The files on several disks, and whether to look for them.
    doubles: Mutex<crate::control::DoublesInfo>,
    doubles_wanted: AtomicBool,
    /// Whether the thread emptying a disk is at work.
    emptying_busy: AtomicBool,
    /// Whether the files of a disk are being compared with their checksums.
    sums_busy: AtomicBool,
    /// Deleted files that were found, and are brought back.
    undeleting: Mutex<undeleting::Undeleting>,
    /// While the thread that takes snapshots is at work, how many wait for it
    /// to let go of the disks, and whether files of removed ones are left.
    snapping: AtomicBool,
    snap_waits: AtomicUsize,
    snap_turn: Mutex<()>,
    snap_litter: AtomicBool,
    /// Set while files are to stay on their disks, for a snapshot; and held
    /// while one is moved to another disk.
    staying: AtomicBool,
    one_file: Mutex<()>,
    /// The process that moves files.
    hands: crate::hands::Orders,
    /// Checks and repairs of filesystems, by data slot: one may be under way.
    fs_checks: Mutex<BTreeMap<usize, crate::fscheck::FsCheck>>,
    /// What the shares hold, as last counted, and how many are going through
    /// folders of theirs (to count them, or to clear a recycle bin).
    sizes: crate::sizes::Sizes,
    walking: AtomicUsize,
    /// Set once the disks and shares are mounted.
    ready: AtomicBool,
    /// Data disks taken out of the array since it started: their devices
    /// are still there, and not to be used.
    leaving: Mutex<std::collections::BTreeSet<usize>>,
    /// Encrypted disks, and an array that is being encrypted.
    locking: locking::Locking,
    converting: converting::Live,
    /// Held while an array beside the first is started by itself.
    starting_one: Mutex<()>,
    /// Such an array goes here, to be looked after.
    hire: mpsc::Sender<Arc<whose::One>>,
}

/// What is known about the filesystem on a device.
#[derive(Clone, Debug, Default)]
struct FsState {
    /// What is on it, for display; `None` if nothing is known of.
    contents: Option<String>,
    /// Whether it has data that is not known.
    unknown: bool,
    /// Whether it is encrypted, and whether it is not open.
    encrypted: bool,
    locked: bool,
    /// Its filesystem type, if it can be mounted.
    mountable: Option<String>,
    /// Why mounting it failed.
    error: Option<String>,
}

/// Does the transfers on a schedule, for as long as the array runs. Not in the
/// first moments, while the shares are being mounted and the network comes up.
fn transfer_when_due(shared: &Shared<'_>) {
    let Some(root) = shared.options.mount_root.as_deref() else {
        return;
    };
    let options = shared.options;
    let _ = options
        .transfers
        .notifier
        .set(Arc::clone(&options.notifier));
    options.transfers.set_ending(false);
    let mut next = Instant::now() + Duration::from_secs(60);
    while !shared.finished.load(Ordering::SeqCst) {
        let waits = shared.waiting() || shared.stop.load(Ordering::SeqCst);
        if Instant::now() >= next && !waits {
            next = Instant::now() + Duration::from_secs(10);
            options
                .transfers
                .do_due(&options.packages, &options.files, root);
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// How long after a start the cache may be trimmed, and how often it is
/// looked at whether it is time to.
const TRIM_AFTER: Duration = Duration::from_secs(300);

/// Runs the mover when asked, and every day at its time.
fn run_mover_when_due(shared: &Shared<'_>) {
    let mut last_due = None;
    let started = Instant::now();
    let mut looked = None::<Instant>;
    while !shared.finished.load(Ordering::SeqCst) {
        let asked = shared.mover_wanted.swap(false, Ordering::SeqCst);
        let due = !asked
            && shared
                .cache_config()
                .and_then(|c| c.mover_at)
                .and_then(|at| crate::cache::parse_time(&at).ok())
                .is_some_and(|at| {
                    let (day, now) = crate::cache::local_day_and_time();
                    let due = now == at && last_due != Some(day);
                    if due {
                        last_due = Some(day);
                    }
                    due
                });
        if asked || due {
            shared.run_mover(if asked { "asked" } else { "schedule" });
        }
        shared.look_for_doubles(started.elapsed() > TRIM_AFTER);
        // Not while everything starts, nor often looked at.
        if started.elapsed() > TRIM_AFTER && looked.is_none_or(|at| at.elapsed() > TRIM_AFTER) {
            looked = Some(Instant::now());
            shared.trim_cache();
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// The whole disks the cache is on (two, if it is mirrored), from the
/// settings in `shares_file`, if there is a cache and they are attached.
/// Lists of unassigned disks leave them out, as they do the array's disks and
/// the boot stick.
fn configured_cache_disks(shares_file: &Path) -> Vec<PathBuf> {
    let mut pools = crate::pools::configured_disks(shares_file);
    let Some(config) = SharesFile::load(shares_file).ok().and_then(|f| f.cache) else {
        return pools;
    };
    let parts: Vec<PathBuf> = match config.mirror {
        Some(_) => crate::pools::newest(crate::mirror::parts(&config.uuid))
            .into_iter()
            .map(|p| p.path)
            .collect(),
        None => crate::cache::find(&config.uuid).into_iter().collect(),
    };
    // Nothing but these tells it of encrypted ones that are closed.
    let closed = config.encrypted.iter();
    let closed = closed.filter_map(|p| crate::crypt::partition(p));
    let parts: Vec<PathBuf> = parts.into_iter().chain(closed).collect();
    pools.extend(parts.iter().filter_map(|p| crate::cache::whole_disk(p)));
    pools
}

/// The folder of `share` on the one of `disks` that has its file `rel`.
fn already_on(disks: &[(usize, PathBuf)], share: &str, rel: &Path) -> Option<PathBuf> {
    let mut its = disks.iter().map(|(_, point)| point.join(share));
    its.find(|at| {
        let file = crate::shares::host_path(at).join(rel);
        file.symlink_metadata().is_ok()
    })
}

/// Checks that `path` is a disk that is not in use (and not one of
/// `in_use`) and blank, or may be erased: one a new member or the cache may
/// be made of.
fn usable_disk(
    path: &Path,
    erase: bool,
    in_use: &[PathBuf],
    cache: &[PathBuf],
) -> std::result::Result<PathBuf, String> {
    use crate::control::DiskContents;
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if cache.contains(&path) {
        return Err(format!(
            "{} is a disk of the cache or of a pool: it is taken out there first",
            path.display()
        ));
    }
    let disks = crate::scan::inventory(None, in_use).map_err(|e| e.to_string())?;
    let Some(disk) = disks.iter().find(|d| d.path == path) else {
        if crate::scan::is_boot_disk(&path) {
            return Err(format!(
                "{} is in use: it is the boot stick, which the system runs from",
                path.display()
            ));
        }
        return Err(format!("{} is not an unassigned disk", path.display()));
    };
    match &disk.contents {
        DiskContents::Blank => {}
        DiskContents::InUse { why } => {
            return Err(format!("{} is in use: {why}", path.display()));
        }
        DiskContents::Unreadable { why } => {
            return Err(format!("{} cannot be read: {why}", path.display()));
        }
        // One that is stopped, perhaps: its disks are in no use then.
        DiskContents::OtherArray { member, .. } if !erase => {
            return Err(format!(
                "{} is {member} of another array: choose to erase it only if that array is not \
                 needed any more, or pick another disk",
                path.display()
            ));
        }
        DiskContents::Data
        | DiskContents::ThisArray { .. }
        | DiskContents::Replaced { .. }
        | DiskContents::Filling { .. }
            if !erase =>
        {
            return Err(format!(
                "{} is not blank: choose to erase it, or pick another disk",
                path.display()
            ));
        }
        _ => {}
    }
    Ok(path)
}

impl Shared<'_> {
    /// The cache's settings, if there is a cache.
    fn cache_config(&self) -> Option<crate::cache::CacheConfig> {
        SharesFile::load(&self.shares_file).ok()?.cache
    }

    /// Where the cache is mounted, if it is.
    fn cache_point(&self) -> Option<PathBuf> {
        let point = crate::cache::mount_point(self.mount_root.as_ref()?);
        crate::shares::is_mount_point(&point).then_some(point)
    }

    /// The whole disks the cache is on, once found.
    fn cache_disks(&self) -> Vec<PathBuf> {
        let mut disks = self.mirror_disks();
        let found = self.cache_found.lock().unwrap().0.clone();
        if let Some(disk) = found.as_deref().and_then(crate::cache::whole_disk)
            && !disks.contains(&disk)
        {
            disks.insert(0, disk);
        }
        disks
    }

    /// Mounts the cache, if there is one and it is not mounted yet.
    fn mount_cache(&self, events: &mut impl FnMut(Event)) {
        if self.waiting() {
            return;
        }
        let mut found = self.cache_found.lock().unwrap();
        let (Some(root), Some(config)) = (&self.mount_root, self.cache_config()) else {
            *found = (None, None);
            return;
        };
        let point = crate::cache::mount_point(root);
        let mirrored = config.mirror.is_some();
        let there = crate::shares::is_mount_point(&point);
        if mirrored && there {
            found.1 = None;
            return;
        }
        let device = match mirrored {
            true => self.mount_mirror(&config, &point),
            false => {
                self.open_parts(&config.encrypted);
                crate::cache::find(&config.uuid).map_err(|e| {
                    match self.is_locked(&config.encrypted) {
                        true => "it is encrypted, and does not open (Storage › Encryption)".into(),
                        false => e,
                    }
                })
            }
        };
        found.0 = device.as_ref().ok().cloned();
        if there {
            found.1 = None;
            return;
        }
        let mounted = device.and_then(|dev| {
            if !mirrored {
                crate::fs::mount(&dev, &point, &config.filesystem)?;
            }
            Ok(dev)
        });
        match mounted {
            Ok(dev) => {
                eprintln!(
                    "paritasd: the cache ({}) mounted on {}",
                    dev.display(),
                    point.display()
                );
                found.1 = None;
            }
            Err(e) => {
                events(Event::Error(format!("the cache: not mounted: {e}")));
                found.1 = Some(e);
            }
        }
    }

    /// The cache's state, if there is one.
    fn cache_status(&self) -> Option<crate::cache::CacheStatus> {
        let config = self.cache_config()?;
        let (device, error) = self.cache_found.lock().unwrap().clone();
        let mount_point = self.cache_point();
        let unprotected_bytes = match &mount_point {
            Some(point) => self.cache_unprotected(point),
            None => 0,
        };
        Some(crate::cache::CacheStatus {
            disk: device.as_deref().and_then(crate::cache::whole_disk),
            device,
            space: mount_point.as_deref().and_then(crate::fs::space),
            error: match (&mount_point, error) {
                (Some(_), _) => None,
                (None, Some(e)) => Some(format!("not mounted: {e}")),
                // Not looked for yet: the data disks are mounted first.
                (None, None) => Some("not mounted yet".into()),
            },
            health: self.options.health.lock().unwrap().get("cache").cloned(),
            mount_point,
            unprotected_bytes,
            mover: self.options.mover.status(),
            trimmed: self.options.trims.last(&config.uuid),
            mirror: self.mirror_status(&config),
            config: Some(config),
        })
    }

    /// The bytes on the cache in the folders of shares whose files go to
    /// the array, counted at most every 15 seconds.
    fn cache_unprotected(&self, point: &Path) -> u64 {
        let mut counted = self.cache_unprotected.lock().unwrap();
        if let Some((at, bytes)) = *counted {
            if at.elapsed() < Duration::from_secs(15) {
                return bytes;
            }
        }
        let bytes = self
            .share_configs()
            .unwrap_or_default()
            .iter()
            .filter(|(c, _)| c.cache.moves() == Some(crate::cache::Direction::ToArray))
            .map(|(c, _)| {
                let dir = crate::shares::host_path(&point.join(&c.name));
                crate::cache::tree(&dir)
                    .0
                    .iter()
                    .map(|(_, size, _)| size)
                    .sum::<u64>()
            })
            .sum();
        *counted = Some((Instant::now(), bytes));
        bytes
    }

    /// Makes `disk` the cache: partitions and formats it, and mounts it.
    fn set_cache(
        &self,
        disk: &Path,
        fs: Option<&str>,
        erase: bool,
        mirror: Option<&Path>,
        encrypt: Option<bool>,
    ) -> std::result::Result<String, String> {
        use crate::fs::{DEFAULT_FILESYSTEM, FILESYSTEMS};
        let fs = match (fs, mirror) {
            (Some("btrfs") | None, Some(_)) => "btrfs",
            (Some(fs), Some(_)) => {
                return Err(format!(
                    "two disks that mirror each other need Btrfs, not {fs}"
                ));
            }
            (fs, None) => fs.unwrap_or(DEFAULT_FILESYSTEM),
        };
        if !FILESYSTEMS.contains(&fs) {
            return Err(format!(
                "cannot make a {fs} filesystem: use xfs, btrfs or ext4"
            ));
        }
        if self.mount_root.is_none() {
            return Err(
                "the cache needs the disks mounted (paritas serve without --no-mount)".into(),
            );
        }
        if self.stop.load(Ordering::SeqCst) || self.finished.load(Ordering::SeqCst) {
            return Err("the array is stopping".into());
        }
        let mut file = SharesFile::load(&self.shares_file)?;
        if file.cache.is_some() {
            return Err("there is a cache already: remove it first (paritas cache remove)".into());
        }
        let members = self.array_disks();
        let spare = configured_cache_disks(&self.shares_file);
        let disk = usable_disk(disk, erase, &members, &spare)?;
        let second = match mirror {
            Some(m) => Some(usable_disk(
                m,
                erase,
                &members,
                &[spare, vec![disk.clone()]].concat(),
            )?),
            None => None,
        };
        let words = match &second {
            Some(second) => format!("{} and {}", disk.display(), second.display()),
            None => disk.display().to_string(),
        };
        let encrypt = self.cache_to_encrypt(encrypt)?;
        let _keys = self.keys_stay();
        let prepare = |disk: &Path, bytes: Option<u64>| {
            let part = crate::cache::prepare_sized(disk, bytes)?;
            self.encrypted_if(encrypt, part)
        };
        eprintln!("paritasd: making the cache on {words} ({fs})");
        let size = |p: &Path| BlockDevice::open(p, false).map_or(0, |d| d.size());
        let mut halves = None;
        let mut both = None;
        let part = match &second {
            None => {
                let part = prepare(&disk, None)?;
                crate::fs::make(&part, fs, "cache")?;
                part
            }
            Some(second) => {
                // Both as large as the smaller, less room for the tables, so
                // that a disk like either can take the other's place.
                let bytes = size(&disk).min(size(second)).saturating_sub(4 << 20);
                let one = prepare(&disk, Some(bytes))?;
                let two = prepare(second, Some(bytes))?;
                both = Some(two.clone());
                crate::mirror::make([&one, &two])?;
                let id = |p: &Path| {
                    crate::mirror::id_of(p).ok_or(format!("{} cannot be read", p.display()))
                };
                halves = Some(crate::mirror::Mirror {
                    ids: vec![id(&one)?, id(&two)?],
                    ..Default::default()
                });
                one
            }
        };
        let uuid = crate::cache::uuid_of(&part)?;
        let mut config = crate::cache::CacheConfig::new(uuid, fs.into(), size(&part));
        config.mirror = halves;
        let its = [Some(part.clone()), both].into_iter().flatten();
        config.encrypted = its.filter_map(|p| crate::crypt::part_of(&p)).collect();
        file.cache = Some(config);
        file.save(&self.shares_file)?;
        let mut problems = Vec::new();
        self.mount_cache(&mut |e| {
            if let Event::Error(e) = e {
                problems.push(e)
            }
        });
        if !problems.is_empty() {
            return Err(format!(
                "the cache was made on {words}, but {}",
                problems.join("; ")
            ));
        }
        self.sync_shares(&mut |e| {
            if let Event::Error(e) = e {
                eprintln!("paritasd: {e}");
            }
        });
        let point = crate::cache::mount_point(self.mount_root.as_ref().expect("checked"));
        let message = format!(
            "{words} {} the cache ({fs}), mounted on {}: shares set to use it (paritas share set \
             NAME --cache yes) write to it first",
            if second.is_some() { "are" } else { "is" },
            point.display()
        );
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    /// Stops using the cache.
    fn remove_cache(&self, force: bool) -> std::result::Result<String, String> {
        if self.options.mover.is_running() || self.mover_wanted.load(Ordering::SeqCst) {
            return Err("the mover is running: stop it first (paritas cache mover stop)".into());
        }
        let mut file = SharesFile::load(&self.shares_file)?;
        let Some(config) = file.cache.clone() else {
            return Err("there is no cache".into());
        };
        if self.mirror_busy() {
            return Err("the cache is being mirrored: wait until it is done".into());
        }
        if self.options.docker.is_on_cache() {
            return Err(
                "Docker keeps its data on the cache: put it on another disk first (Docker › \
                 Docker Settings, or paritas docker enable --on auto)"
                    .into(),
            );
        }
        let point = self.cache_point();
        if let Some(point) = &point {
            let holding: Vec<String> = crate::shares::folders_on(point)
                .into_iter()
                .filter(|name| {
                    std::fs::read_dir(crate::shares::host_path(&point.join(name)))
                        .is_ok_and(|mut d| d.next().is_some())
                })
                .collect();
            if !holding.is_empty() && !force {
                let configs = self.share_configs().unwrap_or_default();
                let kept: Vec<String> = holding
                    .iter()
                    .filter(|name| {
                        configs.iter().any(|(c, _)| {
                            &&c.name == name
                                && !c
                                    .cache
                                    .moves()
                                    .is_some_and(|d| d == crate::cache::Direction::ToArray)
                        })
                    })
                    .cloned()
                    .collect();
                return Err(crate::cache::holding_files(&holding, &kept));
            }
        }
        let _waiting = self.snapshots_wait();
        file.cache = None;
        file.save(&self.shares_file)?;
        // The shares let go of it first, so that it can be unmounted.
        self.sync_shares(&mut |_| {});
        if let Some(point) = &point {
            if let Err(e) = unmount_busy(point) {
                file.cache = Some(config);
                file.save(&self.shares_file)?;
                self.sync_shares(&mut |_| {});
                return Err(e);
            }
            let _ = std::fs::remove_dir(crate::shares::host_path(point));
        }
        let halves = self.mirror_parts();
        let device = self.cache_found.lock().unwrap().0.take();
        // The disk is known by what was opened of it.
        let disk = device.as_deref().and_then(crate::cache::whole_disk);
        let single = device.as_ref().filter(|d| !halves.contains(d));
        for part in halves.iter().chain(single) {
            if let Err(e) = self.close_part(part) {
                eprintln!("paritasd: the cache: {e}");
            }
        }
        self.forget_mirror();
        *self.cache_unprotected.lock().unwrap() = None;
        {
            let mut health = self.options.health.lock().unwrap();
            health.remove("cache");
            health.remove("cache 2");
        }
        let message = match disk {
            Some(disk) => format!(
                "the cache is no longer used; its disk ({}) keeps its files",
                disk.display()
            ),
            None => "the cache is no longer used".into(),
        };
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    fn set_cache_settings(
        &self,
        min_free: Option<u64>,
        mover_at: Option<String>,
    ) -> std::result::Result<String, String> {
        let mut file = SharesFile::load(&self.shares_file)?;
        let Some(cache) = file.cache.as_mut() else {
            return Err("there is no cache".into());
        };
        let mut said = Vec::new();
        if let Some(at) = mover_at {
            cache.mover_at = if at == "off" {
                said.push("the mover runs only when asked".to_string());
                None
            } else {
                let (h, m) = crate::cache::parse_time(&at)?;
                said.push(format!("the mover runs every day at {h:02}:{m:02}"));
                Some(format!("{h:02}:{m:02}"))
            };
        }
        let new_min = min_free.filter(|m| *m != cache.min_free);
        if let Some(bytes) = new_min {
            cache.min_free = bytes;
            said.push(format!(
                "{} is kept free on the cache",
                crate::notify::human_bytes(bytes)
            ));
        }
        if said.is_empty() {
            return Ok("nothing changed".into());
        }
        file.save(&self.shares_file)?;
        if new_min.is_some() {
            self.sync_shares(&mut |e| {
                if let Event::Error(e) = e {
                    eprintln!("paritasd: {e}");
                }
            });
        }
        Ok(said.join("; "))
    }

    fn mover_action(&self, action: &str) -> std::result::Result<String, String> {
        match action {
            "start" => {
                if self.cache_point().is_none() {
                    return Err(if self.cache_config().is_some() {
                        "the cache is not mounted".into()
                    } else {
                        "there is no cache".into()
                    });
                }
                if self.options.mover.is_running() || self.mover_wanted.swap(true, Ordering::SeqCst)
                {
                    return Err("the mover is already running".into());
                }
                Ok("the mover started, in the background: `paritas cache show` follows it".into())
            }
            "stop" => {
                if self.options.mover.stop() {
                    Ok("the mover stops after the file it is moving".into())
                } else {
                    Err("the mover is not running".into())
                }
            }
            _ => Err(format!(
                "unknown mover action {action:?}: use start or stop"
            )),
        }
    }

    /// Tells the cache's disk which of its space is unused, if it takes that
    /// and a week has passed.
    fn trim_cache(&self) {
        let (Some(point), Some(config)) = (self.cache_point(), self.cache_config()) else {
            return;
        };
        let now = crate::notify::now();
        let takes = crate::cache::find(&config.uuid)
            .ok()
            .map(|dev| crate::cache::whole_disk(&dev).unwrap_or(dev))
            .is_some_and(|disk| crate::cache::takes_trim(&disk));
        if !takes || !self.options.trims.due(&config.uuid, now) {
            return;
        }
        // Btrfs does not pass it on while a disk is gone.
        if self.mirror_status(&config).is_some_and(|m| !m.whole()) {
            return;
        }
        let (bytes, error) = match crate::cache::trim(&point) {
            Ok(bytes) => (bytes, None),
            Err(e) => (0, Some(e)),
        };
        eprintln!(
            "paritasd: the cache: {}",
            match &error {
                None => format!(
                    "told its disk that {} are unused (TRIM)",
                    crate::notify::human_bytes(bytes)
                ),
                Some(e) => format!("its disk could not be told what is unused (TRIM): {e}"),
            }
        );
        self.options.trims.done(crate::cache::Trimmed {
            uuid: config.uuid,
            at: now,
            bytes,
            error,
        });
    }

    /// Moves the shares' files between the cache and the data disks, as
    /// each share's cache mode says, until done or stopped.
    fn run_mover(&self, why: &str) {
        let mover = &self.options.mover;
        let (Some(cache), Some(config)) = (self.cache_point(), self.cache_config()) else {
            return;
        };
        if !mover.begin(why, crate::notify::now()) {
            return;
        }
        let _turn = self.moving.lock().unwrap();
        eprintln!("paritasd: the mover started ({why})");
        let stop = || {
            mover.cancelled()
                || self.stop.load(Ordering::SeqCst)
                || self.finished.load(Ordering::SeqCst)
        };
        let mut errors = Vec::new();
        // Its folders for copies: emptied of any left by a run cut short (a
        // crash, a power cut), and removed again at the end.
        let clear = |errors: &mut Vec<String>| {
            let roots = std::iter::once(cache.clone())
                .chain(self.mounted_disks().into_iter().map(|(_, point)| point));
            for root in roots {
                let root = crate::shares::host_path(&root);
                if let Err(e) = self.hands.clear_temp(&root) {
                    errors.push(format!(
                        "{}: {e}",
                        root.join(crate::cache::TEMP_DIR).display()
                    ));
                }
            }
        };
        clear(&mut errors);
        for (share, _) in self.share_configs().unwrap_or_default() {
            if stop() {
                break;
            }
            match share.cache.moves() {
                Some(crate::cache::Direction::ToArray) => {
                    self.move_to_array(&cache, &share, &stop, &mut errors)
                }
                Some(crate::cache::Direction::ToCache) => {
                    self.move_to_cache(&cache, &config, &share, &stop, &mut errors)
                }
                None => {}
            }
        }
        clear(&mut errors);
        if stop() {
            mover.stop();
        }
        *self.cache_unprotected.lock().unwrap() = None;
        if let Some(run) = mover.end(crate::notify::now()) {
            eprintln!("paritasd: the mover ended: {}", run.summary());
            if !errors.is_empty() {
                let more = if errors.len() > 5 {
                    format!(" (and {} more)", errors.len() - 5)
                } else {
                    String::new()
                };
                self.options.notifier.notify(
                    crate::notify::Level::Warning,
                    "The mover could not move every file".to_string(),
                    format!(
                        "{}. Files it could not move stay on the cache, not protected by \
                         parity: {}{more}.",
                        capitalise_first(&run.summary()),
                        errors
                            .iter()
                            .take(5)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("; ")
                    ),
                );
            }
        }
    }

    /// Moves one file, noting what came of it.
    #[allow(clippy::too_many_arguments)]
    fn move_noting(
        &self,
        share: &str,
        from: &Path,
        to: &Path,
        rel: &Path,
        link_to: Option<&Path>,
        stop: &dyn Fn() -> bool,
        errors: &mut Vec<String>,
    ) -> Option<crate::cache::Went> {
        let mover = &self.options.mover;
        let _one = self.one_file_moves(stop);
        match self.hands.move_one(from, to, rel, link_to, false, stop) {
            Ok(crate::cache::Moved::Done(went)) => {
                mover.update(|r| {
                    r.files += 1;
                    r.bytes += went.bytes;
                });
                Some(went)
            }
            Ok(crate::cache::Moved::Skipped(why)) => {
                mover.update(|r| r.skip(format!("{share}/{why}")));
                None
            }
            Err(e) => {
                let what = format!("{share}/{}: {e}", rel.display());
                eprintln!("paritasd: the mover: {what}");
                mover.update(|r| r.skip(what.clone()));
                errors.push(what);
                None
            }
        }
    }

    /// Moves a share's files on the cache to the data disks, placed as the
    /// share places new files.
    fn move_to_array(
        &self,
        cache: &Path,
        share: &ShareConfig,
        stop: &dyn Fn() -> bool,
        errors: &mut Vec<String>,
    ) {
        use crate::shares::host_path;
        let mover = &self.options.mover;
        let from = host_path(&cache.join(&share.name));
        if !from.is_dir() {
            return;
        }
        let closed = self.closed_slot();
        let disks: Vec<(usize, PathBuf)> = self
            .mounted_disks()
            .into_iter()
            .filter(|(slot, _)| closed != Some(*slot))
            .filter(|(slot, _)| self.may_use(share, *slot))
            .collect();
        let choose = |rel: &Path, size: u64| {
            let candidates: Vec<crate::cache::Candidate> = disks
                .iter()
                .filter_map(|(slot, point)| {
                    let space = crate::fs::space(point)?;
                    Some(crate::cache::Candidate {
                        slot: *slot,
                        bytes: space.bytes,
                        free: space.free,
                        depth: crate::cache::folder_depth(
                            &host_path(&point.join(&share.name)),
                            rel,
                        ),
                    })
                })
                .collect();
            let slot = crate::cache::choose_disk(
                &candidates,
                share.allocation,
                share.keep_together,
                share.min_free,
                size,
            )?;
            disks
                .iter()
                .find(|(s, _)| *s == slot)
                .map(|(_, p)| p.join(&share.name))
        };
        let (files, folders) = self.hands.tree(&from);
        // Names of one file go to the disk its first name went to.
        let mut linked: BTreeMap<(u64, u64), (PathBuf, PathBuf)> = BTreeMap::new();
        // Its snapshots would keep the cache's room from being free.
        let mut followed = self.followed(cache, share);
        for (rel, size, id) in files {
            if stop() {
                return;
            }
            mover.update(|r| r.current = Some(format!("{}/{}", share.name, rel.display())));
            let first = linked.get(&id).filter(|_| id != (0, 0)).cloned();
            // Where it is already: a power cut can leave it in both places. On
            // another disk it would be there twice for good, and one of the two
            // out of date once it is changed.
            let there = || already_on(&self.mounted_disks(), &share.name, &rel);
            let to = match &first {
                Some((to, _)) => to.clone(),
                None => {
                    match there().or_else(|| choose(rel.parent().unwrap_or(Path::new("")), size)) {
                        Some(dir) => dir,
                        None => {
                            mover.update(|r| {
                                r.skip(format!(
                                    "{}/{}: no data disk has room for it",
                                    share.name,
                                    rel.display()
                                ))
                            });
                            continue;
                        }
                    }
                }
            };
            if let Err(e) = self.hands.make_share_dir(&to) {
                errors.push(e);
                continue;
            }
            let to = host_path(&to);
            let link_to = first.as_ref().map(|(_, path)| path.as_path());
            let went = self.move_noting(&share.name, &from, &to, &rel, link_to, stop, errors);
            if let Some(went) = went {
                followed.add(&to, &rel, id, &went);
                if id != (0, 0) && first.is_none() {
                    linked.insert(id, (self.unhost(&to), to.join(&rel)));
                }
            }
        }
        followed.go_along();
        // Folders left empty go too; one with nothing in it at all is made
        // on the array first.
        for folder in folders {
            if self.hands.is_empty(&from, &folder) {
                let on_array = disks
                    .iter()
                    .any(|(_, p)| host_path(&p.join(&share.name)).join(&folder).is_dir());
                if !on_array {
                    if let Some(to) = choose(&folder, 0) {
                        let made = self.hands.make_share_dir(&to).and_then(|()| {
                            self.hands
                                .make_folders(&from, &host_path(&to), &folder)
                                .map_err(|e| e.to_string())
                        });
                        if let Err(e) = made {
                            errors.push(format!("{}/{}: {e}", share.name, folder.display()));
                            continue;
                        }
                    }
                }
                let _ = self.hands.remove_folder(&from, &folder);
            }
        }
    }

    /// Moves a share's files on the data disks to the cache, while it has
    /// room.
    fn move_to_cache(
        &self,
        cache: &Path,
        config: &crate::cache::CacheConfig,
        share: &ShareConfig,
        stop: &dyn Fn() -> bool,
        errors: &mut Vec<String>,
    ) {
        use crate::shares::host_path;
        let mover = &self.options.mover;
        let to = cache.join(&share.name);
        if let Err(e) = self.hands.make_share_dir(&to) {
            errors.push(e);
            return;
        }
        let to = host_path(&to);
        let mut linked: BTreeMap<(u64, u64), PathBuf> = BTreeMap::new();
        for (_, point) in self.mounted_disks() {
            let from = host_path(&point.join(&share.name));
            if !from.is_dir() {
                continue;
            }
            let (files, folders) = self.hands.tree(&from);
            for (rel, size, id) in files {
                if stop() {
                    return;
                }
                mover.update(|r| r.current = Some(format!("{}/{}", share.name, rel.display())));
                let first = linked.get(&id).filter(|_| id != (0, 0)).cloned();
                let free = crate::fs::space(cache).map_or(0, |s| s.free);
                if first.is_none() && free < size.saturating_add(config.min_free) {
                    mover.update(|r| {
                        r.skip(format!(
                            "{}/{}: the cache has no room for it",
                            share.name,
                            rel.display()
                        ))
                    });
                    continue;
                }
                let first_name = first.as_deref();
                if self
                    .move_noting(&share.name, &from, &to, &rel, first_name, stop, errors)
                    .is_some()
                    && id != (0, 0)
                    && first.is_none()
                {
                    linked.insert(id, to.join(&rel));
                }
            }
            for folder in folders {
                if self.hands.is_empty(&from, &folder) {
                    if let Err(e) = self.hands.make_folders(&from, &to, &folder) {
                        errors.push(format!("{}/{}: {e}", share.name, folder.display()));
                        continue;
                    }
                    let _ = self.hands.remove_folder(&from, &folder);
                }
            }
        }
    }

    /// A path in the system's mount namespace, from its form seen from here
    /// ([`crate::shares::host_path`]).
    fn unhost(&self, path: &Path) -> PathBuf {
        match path.strip_prefix("/proc/1/root") {
            Ok(rest) => Path::new("/").join(rest),
            Err(_) => path.to_path_buf(),
        }
    }
}

fn device_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Shared<'_> {
    /// Spins the members named down now.
    fn spin_down_now(&self, disks: &[String]) -> std::result::Result<String, String> {
        if disks.is_empty() {
            return Err("name the disks to spin down".into());
        }
        let present = self.named();
        let mut done = Vec::new();
        for d in disks {
            let (one, member) = self.member(d)?;
            let name = one.name_of(member);
            let Some((_, path)) = present.iter().find(|(m, _)| *m == name) else {
                return Err(format!("{name} is not present"));
            };
            self.options
                .spin_down
                .now(&name, path)
                .map_err(|e| format!("{name} cannot be spun down: {e}"))?;
            done.push(name);
        }
        Ok(format!("{} spun down", crate::names::list(&done)))
    }

    fn handle(&self, req: Request) -> Response {
        let req = match crate::sums::answer(&self.options.sums, true, req) {
            Ok(answer) => return answer,
            Err(req) => *req,
        };
        let req = match self.answer_snapshots(req) {
            Ok(answer) => return answer,
            Err(req) => *req,
        };
        let shares_back = matches!(
            &req,
            Request::RestoreStick { parts, .. } if parts.contains(&crate::stick::Part::Shares)
        );
        if matches!(req, Request::Arrays) {
            return self.list_arrays(req);
        }
        let after = match &req {
            Request::ActOnArray { action, array, .. } => {
                if let Some(answer) = self.act_apart(action, array) {
                    return match answer {
                        Ok(message) => Response::Done(message),
                        Err(why) => Response::Error(why),
                    };
                }
                // One that is served is stopped first.
                if action == "forget" && self.called(array).is_ok_and(|o| o.beside.is_some()) {
                    if let Err(why) = self.stop_one(array) {
                        return Response::Error(why);
                    }
                }
                (action == "add").then(|| array.clone())
            }
            _ => None,
        };
        let renamed = match &req {
            Request::ActOnArray { action, array, .. } if action == "rename" => {
                self.called(array).ok()
            }
            _ => None,
        };
        let req = match answer_common(self.options, &|| self.members(), req) {
            Ok(Response::Done(said)) if renamed.is_some() => {
                self.call_anew(renamed.as_deref());
                return Response::Done(said);
            }
            Ok(Response::Done(said)) if after.is_some() => {
                let array = after.unwrap_or_default();
                return Response::Done(self.let_in(&array, said));
            }
            Ok(answer) => {
                if shares_back {
                    self.sync_shares_quietly();
                }
                return answer;
            }
            Err(req) => *req,
        };
        if !req.only_reads() {
            self.disks.forget();
        }
        let result = match req {
            Request::Status => return Response::Status(Box::new(self.status())),
            Request::Format {
                member,
                filesystem,
                erase,
                encrypt,
            } => self.format(&member, filesystem.as_deref(), erase, encrypt),
            Request::Encryption => return Response::Encryption(self.encryption()),
            Request::ActOnEncryption { act } => return self.act_on_encryption(act),
            Request::ParityCheck {
                action,
                policy,
                every_days,
                hours,
                array,
            } => match action.as_str() {
                "schedule" => schedule_checks(&self.options.checks, every_days, hours),
                _ => self
                    .array_called(array.as_deref())
                    .and_then(|one| self.parity_check(&one, &action, policy.as_deref())),
            },
            Request::Shares => return Response::Shares(self.shares()),
            Request::SaveShare { config } => self.save_share(config),
            Request::RemoveShare { name, delete_files } => self.remove_share(&name, delete_files),
            Request::SetCache {
                disk,
                filesystem,
                erase,
                mirror,
                encrypt,
            } => self
                .set_cache(
                    &disk,
                    filesystem.as_deref(),
                    erase,
                    mirror.as_deref(),
                    encrypt,
                )
                .inspect_err(|e| eprintln!("paritasd: the cache was not made: {e}")),
            Request::MirrorCache {
                disk,
                instead,
                erase,
            } => self
                .mirror_on(&disk, instead.as_deref(), erase)
                .inspect_err(|e| eprintln!("paritasd: the cache was not mirrored: {e}")),
            Request::Pools => return Response::Pools(self.list_pools()),
            Request::ActOnPool { pool, act } => self
                .act_on_pool(&pool, &act)
                .inspect_err(|e| eprintln!("paritasd: the pool {pool}: {e}")),
            Request::RemoveCache { force } => self.remove_cache(force),
            Request::SetCacheSettings { min_free, mover_at } => {
                self.set_cache_settings(min_free, mover_at)
            }
            Request::Mover { action } => self.mover_action(&action),
            Request::Empty {
                action,
                disk,
                to,
                order,
                share,
            } => match self.conversion() {
                // What is moved for it is ended with it.
                Some(_) => Err(
                    "an array is being encrypted, which moves files itself: end that \
                                first (Storage › Encryption)"
                        .into(),
                ),
                None => self.empty(
                    &action,
                    disk.as_deref(),
                    &to,
                    order.as_deref(),
                    share.as_deref(),
                ),
            },
            Request::TakeOut { disk, with_files } => self.take_out(&disk, with_files),
            Request::Users => {
                return match crate::users::list() {
                    Ok(u) => Response::Users(u),
                    Err(e) => Response::Error(e),
                };
            }
            Request::AddUser { name, password } => self.add_user(&name, &password),
            Request::SetPassword { name, password } => crate::users::set_password(&name, &password)
                .map(|()| format!("password of {name} changed")),
            Request::RemoveUser { name } => self.remove_user(&name),
            Request::UserShares => {
                return match SharesFile::load(&self.shares_file) {
                    Ok(f) => Response::UserShares(f.user_shares),
                    Err(e) => Response::Error(e),
                };
            }
            Request::SetUserShares { share } => self.set_user_shares(share),
            Request::System => return Response::System(crate::system::info()),
            Request::SetSystem { settings } => crate::system::apply(settings),
            Request::ConfirmNetwork => crate::system::confirm_network(),
            Request::RevertNetwork => crate::system::revert_network(),
            Request::SetRootPassword { password } => {
                crate::system::set_root_password(&password).map(|()| "root's password set".into())
            }
            Request::SetClock { time } => crate::system::set_clock(time),
            Request::Replace {
                member,
                disk,
                force,
            } => self.replace(&member, &disk, force),
            Request::ChangeDisk {
                member,
                disk,
                erase,
            } => self.change_disk(&member, &disk, erase),
            Request::CancelChange { array } => self.cancel_change(array.as_deref()),
            Request::Grow { member, cancel } => self.grow(&member, cancel),
            Request::Erase {
                disk,
                confirm,
                serial,
            } => self.erase(&disk, &confirm, serial.as_deref()),
            Request::CopyStick {
                disk,
                confirm,
                serial,
            } => self.copy_stick((&disk, &confirm, serial.as_deref())),
            Request::Stop { exit } => self.request_stop(exit),
            Request::Start { .. } => Err("the array is already running".into()),
            Request::Create {
                parity,
                data,
                erase,
                unprotected,
            } => self.create_another(parity, data, erase, unprotected),
            Request::Trust { .. } => Err(
                "disks are accepted as they are while the array is stopped: stop it first".into(),
            ),
            Request::AddDisk {
                disk,
                erase,
                parity,
                array,
            } => self.add_disk(&disk, erase, parity, array.as_deref()),
            Request::CheckHealth => {
                read_health(&self.named(), self.options);
                return Response::Status(Box::new(self.status()));
            }
            Request::Detach { disk } => self.detach(&disk),
            Request::SpinDownNow { disks } => self.spin_down_now(&disks),
            Request::MeasureShares { shares } => self.measure_shares(shares),
            Request::Undelete { filter } => {
                return Response::Undelete(Box::new(self.undelete_page(&filter)));
            }
            Request::UndeleteAct { act } => self.undelete_act(act),
            Request::Doubles { action } => return self.doubles(&action),
            Request::EmptyRecycleBin { share } => self.empty_bin(&share),
            Request::RenameShare { name, to } => self.rename_share(&name, &to),
            Request::CheckFilesystem {
                member,
                repair,
                drop_log,
            } => self.check_filesystem(&member, repair, drop_log),
            Request::PutBackRecycled { share, items } => match &self.mount_root {
                Some(root) => crate::files::put_back_recycled(root, &share, &items),
                None => Err("the shares are not mounted".into()),
            },
            Request::Rescan => crate::hotplug::rescan()
                .map(|n| format!("asked {n} disk controller(s) to look for new disks"))
                .map_err(|e| e.to_string()),
            Request::Notifications
            | Request::ReadNotifications { .. }
            | Request::ClearNotifications
            | Request::Notify { .. }
            | Request::NotifySettings
            | Request::SetNotifySettings { .. }
            | Request::TestNotify { .. }
            | Request::DiskDetail { .. }
            | Request::SelfTest { .. }
            | Request::AcknowledgeHealth { .. }
            | Request::CheckedSuspect { .. }
            | Request::Docker
            | Request::SetDocker { .. }
            | Request::ComposeFile { .. }
            | Request::ProjectEnv { .. }
            | Request::LookForImages
            | Request::SetRegistry { .. }
            | Request::RemoveRegistry { .. }
            | Request::SaveProject { .. }
            | Request::RemoveProject { .. }
            | Request::ProjectAction { .. }
            | Request::ProjectLogs { .. }
            | Request::OpenConsole { .. }
            | Request::SetSelfTests { .. }
            | Request::Packages
            | Request::InstallPackage { .. }
            | Request::RemovePackage { .. }
            | Request::Tailscale
            | Request::Wifi
            | Request::ActOnWifi { .. }
            | Request::OpenFiles
            | Request::Remotes
            | Request::SaveRemote { .. }
            | Request::ActOnRemote { .. }
            | Request::Allowlist
            | Request::SetAllowlist { .. }
            | Request::Arrays
            | Request::ActOnArray { .. }
            | Request::MirrorReceiving
            | Request::MirrorSending
            | Request::MirrorKey
            | Request::MirrorVersions { .. }
            | Request::Acme
            | Request::SetAcme { .. }
            | Request::ForgetAcme
            | Request::SetTailscale { .. }
            | Request::TailscaleLogin { .. }
            | Request::TailscaleLogout
            | Request::SetMirrorReceiving { .. }
            | Request::InviteMirror { .. }
            | Request::EndMirror { .. }
            | Request::EnterMirrorKey { .. }
            | Request::LetMirrorRemove { .. }
            | Request::SettleMirror { .. }
            | Request::AcceptMirror { .. }
            | Request::ForgetMirror { .. }
            | Request::SaveMirrorCopy { .. }
            | Request::ForgetMirrorCopy { .. }
            | Request::SendMirrorCopy { .. }
            | Request::RestoreMirror { .. }
            | Request::Ups
            | Request::SetUps { .. }
            | Request::History { .. }
            | Request::Usage
            | Request::Checksums
            | Request::ChecksumsAct { .. }
            | Request::Snapshots { .. }
            | Request::SnapshotsAct { .. }
            | Request::Sas
            | Request::TakeSasFiles { .. }
            | Request::RemoveSasFile { .. }
            | Request::UpdateSasCard { .. }
            | Request::Transfers
            | Request::SaveConnection { .. }
            | Request::ForgetConnection { .. }
            | Request::MakeTransferKey
            | Request::IdentifyHost { .. }
            | Request::ListRemote { .. }
            | Request::StartTransfer { .. }
            | Request::SavePlan { .. }
            | Request::ForgetPlan { .. }
            | Request::RunPlan { .. }
            | Request::Vms
            | Request::SetVms { .. }
            | Request::SaveVm { .. }
            | Request::RemoveVm { .. }
            | Request::VmAction { .. }
            | Request::VmImages
            | Request::OpenVmScreen { .. }
            | Request::DockerObjects
            | Request::ContainerDetail { .. }
            | Request::ContainerAction { .. }
            | Request::ContainerLogs { .. }
            | Request::CreateNetwork { .. }
            | Request::RemoveNetwork { .. }
            | Request::CreateVolume { .. }
            | Request::RemoveVolume { .. }
            | Request::DockerImages
            | Request::RemoveImage { .. }
            | Request::PruneImages { .. }
            | Request::OpenContainerConsole { .. }
            | Request::WebPrefs
            | Request::Stick
            | Request::BackupStick
            | Request::RestoreStick { .. }
            | Request::Update
            | Request::UpdateReleases
            | Request::InstallUpdate { .. }
            | Request::RollBackUpdate
            | Request::SetSpinDown { .. }
            | Request::SpinUp
            | Request::SetSpinUp { .. }
            | Request::SetWebPrefs { .. }
            | Request::FileRoots
            | Request::ListFiles { .. }
            | Request::MakeFolder { .. }
            | Request::RenameFile { .. }
            | Request::FilesAs { .. }
            | Request::FileOp { .. }
            | Request::FileJobs
            | Request::CancelFileJob { .. }
            | Request::OpenFile { .. }
            | Request::StartUpload { .. }
            | Request::FinishUpload { .. }
            | Request::AbortUpload { .. }
            | Request::ResumeUpload { .. }
            | Request::UndoFileJob { .. }
            | Request::LocateFile { .. }
            | Request::OpenZip { .. }
            | Request::FetchUrl { .. } => unreachable!("answered by answer_common"),
            Request::Disks => {
                let limits = self.options.limits;
                return match self.disks.get(|| {
                    self.others(&self.disks_in_use())
                        .map(|d| unassigned_health(d, &limits))
                }) {
                    Ok(disks) => Response::Disks(disks),
                    Err(e) => Response::Error(e),
                };
            }
            Request::MountDisk { disk } => {
                let disks = self.others(&self.disks_in_use());
                let r = mount_unassigned(self.options, disks, &disk);
                self.disks.forget();
                r
            }
            Request::UnmountDisk { disk } => {
                let r = unmount_unassigned(self.options, &disk);
                self.disks.forget();
                r
            }
            Request::WriteImage {
                place,
                path,
                disk,
                confirm,
            } => {
                let disks = self.others(&self.disks_in_use());
                let r = write_image(self.options, disks, &place, &path, &disk, &confirm);
                self.disks.forget();
                r
            }
        };
        match result {
            Ok(message) => Response::Done(message),
            Err(why) => Response::Error(why),
        }
    }

    /// Starts, pauses, resumes or cancels a parity check.
    fn parity_check(
        &self,
        one: &whose::One,
        action: &str,
        policy: Option<&str>,
    ) -> std::result::Result<String, String> {
        use crate::check::{Outcome, Policy};
        let checks = &one.checks;
        match action {
            "start" => {
                let policy = policy.map(Policy::parse).transpose()?.unwrap_or_default();
                if !one.array.superblock().has_parity() {
                    return Err("the array has no parity disk: there is nothing to check".into());
                }
                let uuid = one.array.superblock().array_uuid.to_string();
                checks.start(&uuid, one.array.check_bytes(), policy, false)?;
                Ok(format!(
                    "parity check started ({}), in the background: the shares stay available{}",
                    match policy {
                        Policy::Report => "reporting mismatches, changing nothing",
                        Policy::Rewrite => "rewriting parity where it is wrong",
                        Policy::Repair => "repairing the disk found wrong",
                    },
                    if one.array.has_operations() {
                        "; it begins once the rebuild finishes"
                    } else {
                        ""
                    }
                ))
            }
            "pause" => checks.pause(true).map(|()| "parity check paused".into()),
            "resume" if checks.go_on_now(crate::quiet::time_of_day()) => {
                Ok("the parity check goes on now, and does not keep to its hours any more".into())
            }
            "resume" => checks.pause(false).map(|()| {
                let book = checks.book();
                match book.waits_for_hours(crate::quiet::time_of_day()) {
                    Some(hours) => {
                        format!("parity check resumed: it goes on in its hours, {hours}")
                    }
                    None => "parity check resumed".into(),
                }
            }),
            "cancel" => checks
                .end(Outcome::Cancelled, None)
                .map(|_| "parity check cancelled".into())
                .ok_or_else(|| "no parity check is in progress".into()),
            other => Err(format!(
                "{other:?} is not a parity check action: start, pause, resume, cancel or schedule"
            )),
        }
    }

    fn status(&self) -> ArrayStatus {
        let mut status = self.status_of(&self.main);
        if status.emptying.is_none() {
            // A share on its way into a pool is of no array.
            let moved = self.emptying();
            let pooled = |s: &crate::empty::EmptyStatus| {
                self.arrays().iter().all(|one| one.array.uuid() != s.array)
            };
            status.emptying = moved.filter(pooled).map(Box::new);
        }
        let beside = self.beside.read().unwrap().clone();
        if !beside.is_empty() {
            let file = crate::arrays::file_beside(&self.shares_file);
            let names = crate::arrays::ArraysFile::load(&file).unwrap_or_default();
            let name = names.name(self.main.array.superblock().array_uuid);
            status.name = Some(name.unwrap_or("Main").to_owned());
            status.beside = beside.iter().map(|one| self.status_of(one)).collect();
        }
        status
    }

    fn status_of(&self, one: &whose::One) -> ArrayStatus {
        let slots = one.array.data_slots();
        let mut devices = self.devices();
        devices.retain(|(s, _)| slots.iter().any(|i| i.slot == *s && !i.leaving));
        let mut status = ArrayStatus::of(&one.array, &devices);
        status.name = one.name();
        for m in &mut status.members {
            if let Ok(member) = parse_member(&m.name) {
                m.name = one.name_of(member);
            }
        }
        if one.beside.is_none() {
            status.cache = self.cache_status().map(Box::new);
        }
        status.changing = self.change_status(one);
        status.growing = Self::growing_status(one);
        status.room = Self::room_status(one);
        status.emptying = self
            .options
            .emptying
            .status(&status.array_uuid)
            .map(Box::new);
        status.parity_check = crate::control::CheckInfo::of(one.checks.book());
        if !one.array.superblock().has_parity() {
            // Left out until there is something to check.
            status.parity_check.next_due = None;
        }
        if status.parity_check.running.is_some() {
            let check = &mut status.parity_check;
            check.waiting_for = one.array.check_blocked();
            let blocked = check.waiting_for.is_some();
            if let Some(hours) = check
                .hours
                .as_ref()
                .filter(|_| !blocked && check.out_of_hours)
            {
                check.waiting_for = Some(format!("for its hours, {hours}"));
            }
            check.waiting = check.waiting_for.is_some();
            status.parity_check.slowed = one.check_after.lock().unwrap().is_some();
            if !blocked {
                status.parity_check.seconds_left = one.checks.seconds_left();
            }
        }
        let health = self.options.health.lock().unwrap().clone();
        let paces = one.paces.lock().unwrap().clone();
        for m in &mut status.members {
            m.suspect = self.options.suspects.of(&m.name);
            if let (Some(at), Some((_, pace))) = (m.checkpoint, paces.get(&m.name)) {
                m.per_second = pace.per_second();
                m.seconds_left = pace.seconds_for(m.bytes.saturating_sub(at));
            }
            // The attribute table is for the disk's page only.
            m.health = health.get(&m.name).map(|h| crate::health::DiskHealth {
                attributes: Vec::new(),
                ..h.clone()
            });
            if let Some(disk) = &m.disk {
                m.spin = Some(self.options.spin_down.state(&m.name));
                m.about = Some(crate::control::DiskAbout::of(disk));
            }
        }
        status.self_test_days = self.options.self_test_schedule.every_days();
        status.spin_down_minutes = self.options.spin_down.settings().minutes;
        let filesystems = self.filesystems.lock().unwrap().clone();
        let checks = self.fs_checks.lock().unwrap().clone();
        for (device, (slot, _)) in status.devices.iter_mut().zip(&devices) {
            device.pending = !filesystems.contains_key(slot);
            let state = filesystems.get(slot).cloned().unwrap_or_default();
            device.filesystem = state.contents;
            device.unknown_data = state.unknown;
            (device.encrypted, device.locked) = (state.encrypted, state.locked);
            device.mount_error = state.error;
            device.fs_check = checks.get(slot).cloned();
            device.mount_point = crate::fs::mount_points(&device_name(&device.path))
                .into_iter()
                .next();
            device.space = device.mount_point.as_deref().and_then(crate::fs::space);
        }
        // With what was found on the disks.
        status.summary = crate::control::HealthSummary::of(&status);
        status
    }

    /// Looks at what is on `slot`'s device, or on what is opened of it if it is
    /// encrypted: [`crate::fs::probe`], but while
    /// bytes of the slot are lost, an empty answer is checked with
    /// [`crate::fs::probe_filesystems`], and an error if that finds nothing
    /// too: the disk is never taken as empty because a read failed.
    fn probe(&self, slot: usize, path: &Path) -> std::result::Result<crate::fs::Contents, String> {
        use crate::fs::Contents;
        let path = &locking::inner(path);
        let found = crate::fs::probe(path)?;
        // blkid reads many places, and takes one that fails as finding
        // nothing there: with bytes lost, an empty answer is not one.
        if !matches!(found, Contents::Nothing | Contents::Unknown)
            || !self
                .whose(slot)
                .array
                .lost()
                .get(&slot)
                .is_some_and(|r| !r.is_empty())
        {
            return Ok(found);
        }
        match crate::fs::probe_filesystems(path)? {
            Contents::Nothing | Contents::Unknown => Err(format!(
                "what {} holds cannot be told: some of its bytes are lost (paritas lost)",
                member_name(Member::Data(slot))
            )),
            found => Ok(found),
        }
    }

    /// Looks at what is on `slot`'s device, and mounts it if it holds a
    /// filesystem and is not mounted yet. Returns where it was mounted.
    fn probe_and_mount(
        &self,
        slot: usize,
        path: &Path,
    ) -> std::result::Result<Option<PathBuf>, String> {
        let mut found = self.probe(slot, path);
        let mut closed = None;
        if found == Ok(crate::fs::Contents::Encrypted) {
            match self.open_slot(slot, path) {
                Some(Ok(())) => found = self.probe(slot, path),
                Some(Err(e)) => closed = Some(format!("it does not open: {e}")),
                None => {}
            }
        }
        let at = &locking::inner(path);
        let mut state = Self::what_was_found(&found);
        if self.lost_header(slot, path) && state.mountable.is_none() {
            (state.locked, state.unknown) = (true, false);
            state.contents = Some("encrypted".into());
            closed = Some(locking::DAMAGED.into());
        }
        state.encrypted = at != path || state.locked;
        if state.locked {
            state.error = closed;
        }
        let mut result = Ok(None);
        if let (Some(root), Some(fs)) = (&self.mount_root, &state.mountable) {
            if crate::fs::mount_points(&device_name(path)).is_empty() {
                let point = crate::fs::mount_point(root, slot);
                match crate::fs::mount(at, &point, fs).inspect(|()| {
                    // Its disk may have been changed for a larger one.
                    crate::fs::grow(at, &point, fs);
                }) {
                    Ok(()) => result = Ok(Some(point)),
                    Err(e) => {
                        state.error = Some(e.clone());
                        result = Err(e);
                    }
                }
            }
        } else if let Some(t) = state
            .contents
            .as_ref()
            .filter(|_| state.mountable.is_none() && !state.locked)
        {
            if self.mount_root.is_some() {
                state.error = Some(format!("{t} is not a filesystem Paritas mounts"));
            }
        }
        if let Err(e) = found {
            result = Err(e);
        } else if let Some(e) = state.error.as_ref().filter(|_| state.locked) {
            result = Err(e.clone());
        }
        self.filesystems.lock().unwrap().insert(slot, state);
        result
    }

    /// Looks at what is on `slot`'s device, without opening or mounting it.
    fn look_only(&self, slot: usize, path: &Path) {
        let mut state = Self::what_was_found(&self.probe(slot, path));
        if self.lost_header(slot, path) && state.mountable.is_none() {
            (state.locked, state.unknown) = (true, false);
            state.contents = Some("encrypted".into());
            state.error = Some(locking::DAMAGED.into());
        }
        state.encrypted = state.locked;
        self.filesystems.lock().unwrap().insert(slot, state);
    }

    fn what_was_found(found: &std::result::Result<crate::fs::Contents, String>) -> FsState {
        use crate::fs::{Contents, FILESYSTEMS};
        let mut state = FsState::default();
        match found {
            Ok(Contents::Nothing) => {}
            Ok(Contents::Encrypted) => {
                state.contents = Some("encrypted".into());
                state.locked = true;
            }
            Ok(Contents::Unknown) => state.unknown = true,
            Ok(Contents::Filesystem(t)) => {
                state.contents = Some(t.clone());
                state.mountable = FILESYSTEMS.contains(&t.as_str()).then(|| t.clone());
            }
            Ok(Contents::Partitioned(t)) => state.contents = Some(format!("partitioned ({t})")),
            Err(e) => state.error = Some(e.clone()),
        }
        state
    }

    /// Before mounting at the start: a data disk whose filesystem changed
    /// since the last clean stop was written to elsewhere (see
    /// [`crate::elsewhere`]), so parity is rewritten from the data.
    fn written_elsewhere(&self) {
        let changed = self.options.signatures.changed(
            &self.main.array.superblock().array_uuid.to_string(),
            &self.readable(&self.devices()),
        );
        for one in self.arrays() {
            let slots = crate::arrays::slots(&one.array.superblock());
            let its: Vec<usize> = changed
                .iter()
                .copied()
                .filter(|s| slots.contains(s))
                .collect();
            if !its.is_empty() {
                self.changed_elsewhere(&one, &its);
            }
        }
    }

    /// Parity of `one` does not follow what was written to its disks `changed`.
    fn changed_elsewhere(&self, one: &whose::One, changed: &[usize]) {
        let alone = !one.array.superblock().has_parity();
        if alone && one.array.swapping().is_none() {
            return;
        }
        // What was copied to a new disk is not what is on the old one now.
        if let Some(Member::Data(slot)) = one.array.swapping().map(|s| s.member)
            && changed.contains(&slot)
        {
            one.array.cancel_swap();
        }
        if alone {
            return;
        }
        let names: Vec<String> = changed
            .iter()
            .map(|s| member_name(Member::Data(*s)))
            .collect();
        let names = crate::names::list(&names);
        let started = match self.parity_check(one, "start", Some("rewrite")) {
            Ok(_) => "A parity check rewriting parity from the data has started; until it \
                      ends, a disk that fails may be rebuilt wrong where that was written."
                .to_string(),
            Err(e) => format!(
                "A parity check rewriting parity could not start ({e}): start one with \
                 `paritas check --policy rewrite` or from Storage › Settings."
            ),
        };
        let body = format!(
            "The filesystem on {names} changed while the array was stopped: it was written \
             to elsewhere (mounted in another computer, or by hand), where parity does not \
             follow. {started}"
        );
        eprintln!("paritasd: {body}");
        self.options.notifier.notify(
            crate::notify::Level::Warning,
            format!(
                "{} was written to while the array was stopped",
                capitalise_first(&names)
            ),
            &body,
        );
    }

    /// Starts the scheduled self-test of a disk that is due, one at a time,
    /// while the array is not at work on its own.
    fn test_when_due(&self, status: &ArrayStatus, disks: &[(String, PathBuf)]) {
        let options = self.options;
        let all: Vec<&ArrayStatus> = status.all().collect();
        let at_work = all.iter().any(|a| {
            a.parity_check.running.is_some()
                || !a.rebuilding.is_empty()
                || a.members.iter().any(|m| m.checkpoint.is_some())
        });
        if at_work || !options.self_tests.lock().unwrap().is_empty() {
            return;
        }
        let mut known: Vec<(String, (String, PathBuf))> = disks
            .iter()
            .filter_map(|d| {
                let mut members = all.iter().flat_map(|a| &a.members);
                let m = members.find(|m| m.name == d.0)?;
                let of_health = m.health.as_ref().and_then(|h| h.serial.clone());
                let serial = of_health.or_else(|| m.about.as_ref()?.serial.clone())?;
                Some((serial, d.clone()))
            })
            .collect();
        // The cache's too: what was written last is on them alone.
        for (i, disk) in self.cache_disks().into_iter().enumerate() {
            let name = if i == 0 { "cache" } else { "cache 2" };
            let health = options.health.lock().unwrap().get(name).cloned();
            if let Some(serial) = health.and_then(|h| h.serial) {
                known.push((serial, (name.into(), disk)));
            }
        }
        for (name, disk) in self.pool_disks() {
            let health = options.health.lock().unwrap().get(&name).cloned();
            if let Some(serial) = health.and_then(|h| h.serial) {
                known.push((serial, (name, disk)));
            }
        }
        let serials: Vec<String> = known.iter().map(|(s, _)| s.clone()).collect();
        let schedule = &options.self_test_schedule;
        let now = now_secs();
        let Some(due) = schedule.next(&serials, now) else {
            return;
        };
        let Some((_, (name, disk))) = known.iter().find(|(s, _)| *s == due) else {
            return;
        };
        schedule.tested(&due, now);
        let tests = crate::health::self_tests(disk, true);
        if !tests.supported || tests.running.is_some() {
            return;
        }
        match crate::health::start_self_test(disk, crate::health::SelfTest::Long) {
            Ok(()) => {
                eprintln!("paritasd: {name}: its scheduled self-test started");
                watch_self_test(options, name.clone(), disk.clone());
            }
            Err(e) => eprintln!("paritasd: {name}: its scheduled self-test did not start: {e}"),
        }
    }

    /// On a recovery drive's first start: restores the newest backup of
    /// the settings from the array's disks onto it, and restarts. Reached
    /// when [`recover_before_start`] found none.
    fn recover_stick(&self) {
        use crate::notify::Level;
        use crate::stick::{Recovery, in_system};
        let Some(root) = &self.mount_root else {
            return;
        };
        if !Path::new(crate::system::RELEASE).exists() {
            return;
        }
        let mounts = std::fs::read_to_string(crate::stick::SYSTEM_MOUNTS).unwrap_or_default();
        let dirs: Vec<PathBuf> = crate::stick::backup_dirs(&mounts, root)
            .iter()
            .map(|d| in_system(d))
            .collect();
        let notify = |level, title: &str, body: String| {
            self.options.notifier.notify(level, title.to_string(), body);
        };
        match crate::stick::recover(&in_system(Path::new(crate::system::STICK)), &dirs) {
            Recovery::None => {}
            Recovery::Restored(from) => {
                eprintln!(
                    "paritasd: recovery drive: settings restored from {}, restarting to use them",
                    from.display()
                );
                if let Err(e) = crate::fs::host_run(
                    "systemctl",
                    &["--no-block", "reboot"].map(std::ffi::OsStr::new),
                ) {
                    notify(
                        Level::Warning,
                        "The settings were restored",
                        format!(
                            "Restart the system to use them: it did not restart by itself ({e})."
                        ),
                    );
                }
            }
            Recovery::Failed(why) => notify(
                Level::Warning,
                "The settings were not restored",
                format!(
                    "This is a recovery drive, but {why}. Set the system up on the web page, or \
                     restore a backup of the settings with paritas system restore."
                ),
            ),
        }
    }

    /// Settings that a power cut emptied, before the server kept copies of
    /// them, are taken from the backups on the array: the list of the shares
    /// above all, without which none is there.
    fn refill_settings(&self) {
        use crate::stick::in_system;
        let Some(root) = &self.mount_root else {
            return;
        };
        if !Path::new(crate::system::RELEASE).exists() {
            return;
        }
        let mounts = std::fs::read_to_string(crate::stick::SYSTEM_MOUNTS).unwrap_or_default();
        let dirs: Vec<PathBuf> = crate::stick::backup_dirs(&mounts, root)
            .iter()
            .map(|d| in_system(d))
            .collect();
        for (name, from) in crate::stick::refill(&in_system(Path::new(crate::system::STICK)), &dirs)
        {
            let from = from.file_name().unwrap_or_default().to_string_lossy();
            self.options.notifier.notify(
                crate::notify::Level::Warning,
                "A setting was lost, and is back",
                format!(
                    "{name} on the boot drive was empty, as a power cut just after a change can \
                     leave it. It was taken from the backup {from} on the array. Look whether what \
                     you changed last is right."
                ),
            );
        }
    }

    /// Starts Docker and the virtual machines, those that are on, once the
    /// disks are mounted.
    ///
    /// In the background: the server can be asked to stop meanwhile (see
    /// [`Shared::stop_docker_and_vms`]).
    fn start_docker_and_vms(&self) {
        let Some(root) = self.mount_root.clone().filter(|_| !self.waiting()) else {
            return;
        };
        let (docker, vms) = (self.options.docker.clone(), self.options.vms.clone());
        docker.allow_start();
        vms.allow_start();
        let receiving = Arc::clone(&self.options.receiving);
        let turn = Arc::clone(&self.options.guests);
        let _ = thread::Builder::new()
            .name("paritas-guests".into())
            .spawn(move || {
                let _turn = turn.lock().unwrap();
                if let Some(why) = receiving.start(&root.join(crate::shares::USER_DIR)) {
                    eprintln!("paritasd: Mirror Backup takes no copies in: {why}");
                }
                // Usable at once: Docker may take a while.
                vms.disks_mounted(&root);
                docker.array_started(&root);
                vms.array_started(&root);
            });
    }

    /// Stops Docker and the virtual machines, which hold files on the
    /// disks; what is only starting gives up first. Why it could not, if so.
    fn stop_docker_and_vms(&self) -> Vec<String> {
        let (docker, vms) = (&self.options.docker, &self.options.vms);
        self.options.transfers.set_ending(true);
        self.options.files.end_all(Duration::from_secs(15));
        docker.cancel_start();
        vms.cancel_start();
        let _turn = self.options.guests.lock().unwrap();
        self.options.receiving.stop();
        [vms.array_stopping(), docker.array_stopping()]
            .into_iter()
            .filter_map(|r| r.err())
            .collect()
    }

    /// Mounts what there is and starts what runs on it: at the start, or once
    /// the passphrase was given.
    fn come_up(&self, events: &mut impl FnMut(Event)) {
        self.end_waiting();
        self.written_elsewhere();
        self.mount_all(events);
        self.recover_stick();
        self.sync_shares(events);
        self.ready.store(true, Ordering::SeqCst);
        self.start_docker_and_vms();
    }

    /// Mounts every device holding a filesystem, then the cache.
    fn mount_all(&self, events: &mut impl FnMut(Event)) {
        if self.waiting() {
            return;
        }
        for (slot, path) in self.devices() {
            match self.probe_and_mount(slot, &path) {
                Ok(Some(point)) => events(Event::Mounted { slot, point }),
                Ok(None) => {}
                Err(e) => events(Event::Error(format!(
                    "{}: not mounted: {e}",
                    member_name(Member::Data(slot))
                ))),
            }
        }
        // The cache is named in the shares' file, which may be one of those.
        self.refill_settings();
        self.mount_cache(events);
        self.mount_pools(events);
    }

    fn format(
        &self,
        member: &str,
        fs: Option<&str>,
        erase: bool,
        encrypt: Option<bool>,
    ) -> std::result::Result<String, String> {
        use crate::fs::{Contents, DEFAULT_FILESYSTEM, FILESYSTEMS};
        let fs = fs.unwrap_or(DEFAULT_FILESYSTEM);
        if !FILESYSTEMS.contains(&fs) {
            return Err(format!(
                "cannot make a {fs} filesystem: use xfs, btrfs or ext4"
            ));
        }
        let Member::Data(slot) = parse_member(member)? else {
            return Err("only data disks hold filesystems".into());
        };
        let name = member_name(Member::Data(slot));
        let devices = self.devices();
        let served = devices.iter().find(|(s, _)| *s == slot);
        let Some((_, path)) = served.filter(|_| self.has_slot(slot)) else {
            return Err(format!("{name} is not served"));
        };
        if let Some(why) = self.away(slot) {
            return Err(format!("{why}: put it back, or replace it, first"));
        }
        if self.waiting() {
            return Err(self.not_ready());
        }
        if self.is_being_converted(slot) {
            return Err(format!("{name} is being encrypted (Storage › Encryption)"));
        }
        let encrypt = self.to_encrypt(slot, encrypt)?;
        {
            let mut formatting = self.formatting.lock().unwrap();
            if formatting.is_some() {
                return Err("another disk is being formatted; try again when it is done".into());
            }
            if self.stop.load(Ordering::SeqCst) || self.finished.load(Ordering::SeqCst) {
                return Err("the array is stopping".into());
            }
            *formatting = Some(slot);
        }
        let result = (|| {
            if let Some(point) = crate::fs::mount_points(&device_name(path)).first() {
                return Err(format!("{name} is mounted on {}", point.display()));
            }
            let found = self.probe(slot, path)?;
            if matches!(found, Contents::Nothing | Contents::Unknown)
                && self.lost_header(slot, path)
            {
                return Err(format!(
                    "{name}: {}; or, to give up what is on it, erase it first (paritas erase disk{})",
                    locking::DAMAGED,
                    slot + 1
                ));
            }
            match found {
                Contents::Nothing => {}
                Contents::Unknown if erase => {}
                Contents::Unknown => {
                    return Err(format!(
                        "{name} ({}) is not empty: it holds data that is not known, which may \
                         be a damaged filesystem. Formatting it has to be asked for with --erase",
                        path.display()
                    ));
                }
                Contents::Filesystem(t) => {
                    return Err(format!(
                        "{name} ({}) already holds a {t} filesystem; to format it anyway, \
                         erase it first (paritas erase disk{})",
                        path.display(),
                        slot + 1
                    ));
                }
                Contents::Encrypted => {
                    return Err(format!(
                        "{name} ({}) is encrypted, and not open: unlock it, or, to format it \
                         anyway, erase it first (paritas erase disk{})",
                        path.display(),
                        slot + 1
                    ));
                }
                Contents::Partitioned(t) => {
                    return Err(format!(
                        "{name} ({}) holds a {t} partition table; to format it anyway, \
                         erase it first (paritas erase disk{})",
                        path.display(),
                        slot + 1
                    ));
                }
            }
            eprintln!(
                "paritasd: making a {fs} filesystem on {name} ({})",
                path.display()
            );
            let (at, fs_as) = match encrypt {
                true => (self.encrypt_disk(slot, path)?, format!("{fs}, encrypted")),
                false => {
                    self.let_go(slot, path)?;
                    (path.clone(), fs.to_owned())
                }
            };
            crate::fs::make(&at, fs, &format!("disk{}", slot + 1))?;
            Ok(match self.probe_and_mount(slot, path) {
                Ok(Some(point)) => {
                    format!(
                        "{name} formatted ({fs_as}) and mounted on {}",
                        point.display()
                    )
                }
                Ok(None) => format!("{name} formatted ({fs_as})"),
                Err(e) => format!("{name} formatted ({fs_as}), but not mounted: {e}"),
            })
        })();
        *self.formatting.lock().unwrap() = None;
        if let Ok(message) = &result {
            eprintln!("paritasd: {message}");
            // The new disk joins the shares that may use it.
            self.sync_shares(&mut |e| {
                if let Event::Error(e) = e {
                    eprintln!("paritasd: {e}");
                }
            });
        }
        result
    }

    /// Each served slot's device. There are more once a disk was added.
    fn devices(&self) -> Vec<(usize, PathBuf)> {
        self.devices.read().unwrap().clone()
    }

    /// Whether the array serves the data disk in `slot`, and it is not
    /// being taken out.
    fn has_slot(&self, slot: usize) -> bool {
        self.devices().iter().any(|(s, _)| *s == slot)
            && !self.leaving.lock().unwrap().contains(&slot)
    }

    /// Says so if data disk `slot` is missing with nothing to stand in for it:
    /// nothing of it can be read or written now.
    fn away(&self, slot: usize) -> Option<String> {
        let slots = self.data_slots();
        let away = slots.iter().any(|i| i.slot == slot && !i.readable);
        let name = member_name(Member::Data(slot));
        away.then(|| format!("{name} is missing, and nothing stands in for it"))
    }

    /// Where everything of the array's is mounted: its shares, disks and
    /// cache.
    fn points(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self.user_root().into_iter().collect();
        out.extend(self.disk_mounts().into_iter().map(|(_, at)| at));
        out.extend(self.cache_point());
        out.extend(self.mounted_pools().into_iter().map(|(_, at)| at));
        out
    }

    /// The data disks mounted at their mount points, with those points.
    fn mounted_disks(&self) -> Vec<(usize, PathBuf)> {
        // One that went missing with nothing to stand in for it still has its
        // mount, and gives errors: new files would go there, and be lost.
        let cut_off = self.cut_off();
        let mut disks = self.disk_mounts();
        disks.retain(|(slot, _)| !cut_off.iter().any(|(s, _)| s == slot));
        disks
    }

    /// The same, with those that went missing.
    fn disk_mounts(&self) -> Vec<(usize, PathBuf)> {
        let Some(root) = &self.mount_root else {
            return Vec::new();
        };
        self.devices()
            .iter()
            .filter(|(slot, _)| self.has_slot(*slot))
            .filter_map(|(slot, path)| {
                let point = crate::fs::mount_point(root, *slot);
                crate::fs::mount_points(&device_name(path))
                    .contains(&point)
                    .then_some((*slot, point))
            })
            .collect()
    }

    fn user_root(&self) -> Option<PathBuf> {
        Some(self.mount_root.as_ref()?.join(crate::shares::USER_DIR))
    }

    /// Every share: those with settings, and folders found on the disks.
    fn share_configs(&self) -> std::result::Result<Vec<(ShareConfig, bool)>, String> {
        let file = SharesFile::load(&self.shares_file)?;
        let mut shares: BTreeMap<String, (ShareConfig, bool)> = file
            .shares
            .into_iter()
            .map(|c| (c.name.clone(), (c, true)))
            .collect();
        for (slot, point) in self.mounted_disks() {
            let one = self.whose(slot);
            let array = one.beside.is_some().then(|| one.array.uuid());
            for name in crate::shares::folders_on(&point) {
                shares.entry(name.clone()).or_insert_with(|| {
                    (
                        ShareConfig {
                            name,
                            array: array.clone(),
                            ..ShareConfig::default()
                        },
                        false,
                    )
                });
            }
        }
        for (pool, point) in self.mounted_pools() {
            for name in crate::shares::folders_on(&point) {
                shares.entry(name.clone()).or_insert_with(|| {
                    let config = ShareConfig {
                        name,
                        pool: Some(pool.uuid.clone()),
                        ..ShareConfig::default()
                    };
                    (config, false)
                });
            }
        }
        // Docker's data on the cache: its programs' folders are there too,
        // and stay there, whatever the share is set to. The mover would
        // take them from under the programs.
        if self.options.docker.is_on_cache() {
            let name = crate::docker::APPDATA;
            let (config, _) = shares.entry(name.into()).or_insert_with(|| {
                let config = ShareConfig {
                    name: name.into(),
                    ..ShareConfig::default()
                };
                (config, false)
            });
            config.cache = crate::cache::CacheMode::Only;
        }
        // In a pool too, and so are the machines' disks: new files in these
        // shares belong beside them.
        let guests = [
            (crate::docker::APPDATA, self.options.docker.pool()),
            (crate::vms::FOLDER, self.options.vms.pool()),
        ];
        for (name, pool) in guests {
            let Some(pool) = pool else { continue };
            let (config, _) = shares.entry(name.into()).or_insert_with(|| {
                let config = ShareConfig {
                    name: name.into(),
                    ..ShareConfig::default()
                };
                (config, false)
            });
            config.cache = crate::cache::CacheMode::No;
            (config.pool, config.array, config.disks) = (Some(pool), None, None);
        }
        Ok(shares.into_values().collect())
    }

    /// The share's folder on each mounted disk it may use, made if missing.
    /// Disks the share may not use still show their folder's files, but
    /// get no new ones.
    ///
    /// The cache, when mounted, comes first: its folder takes new files
    /// while it has its minimum free space if the share uses the cache, and
    /// otherwise only shows the files left there. A share kept on the
    /// cache only gets no new files on the data disks (unless the cache is
    /// not there).
    fn branches(&self, config: &ShareConfig) -> std::result::Result<Vec<Branch>, String> {
        let mut branches = Vec::new();
        let mut to_cache = false;
        if let (Some(point), Some(cache)) = (self.cache_point(), self.cache_config()) {
            let dir = point.join(&config.name);
            if config.cache.writes_to_cache() {
                crate::shares::make_share_dir(&dir)?;
                branches.push(Branch {
                    path: dir,
                    create: true,
                    min_free: Some(cache.min_free),
                });
                to_cache = true;
            } else if crate::shares::host_path(&dir).is_dir() {
                branches.push(Branch {
                    path: dir,
                    create: false,
                    min_free: None,
                });
            }
        }
        let disks_writable = !to_cache || config.cache.writes_to_disks();
        let closed = self.closed_slot();
        for (slot, point) in self.mounted_disks() {
            let dir = point.join(&config.name);
            let create = disks_writable && closed != Some(slot) && self.may_use(config, slot);
            if create {
                crate::shares::make_share_dir(&dir)?;
            } else if !crate::shares::host_path(&dir).is_dir() {
                continue;
            }
            branches.push(Branch {
                path: dir,
                create,
                min_free: None,
            });
        }
        for (pool, point) in self.mounted_pools() {
            let dir = point.join(&config.name);
            let create = disks_writable && config.pool.as_ref() == Some(&pool.uuid);
            if create {
                crate::shares::make_share_dir(&dir)?;
            } else if !crate::shares::host_path(&dir).is_dir() {
                continue;
            }
            branches.push(Branch {
                path: dir,
                create,
                min_free: None,
            });
        }
        if branches.is_empty() && self.array_of(config).is_none() {
            return Err(match config.pool {
                Some(_) => "the pool it belongs to is not in use".into(),
                None => "the array it belongs to is not in use".into(),
            });
        }
        Ok(branches)
    }

    /// Mounts every share not mounted yet at `/mnt/user/<name>`, and brings
    /// mounted ones up to date with their settings and the disks mounted.
    /// Mounts every share not mounted yet, brings mounted ones up to date,
    /// and shares them over the network as set.
    fn sync_shares(&self, events: &mut impl FnMut(Event)) {
        if self.waiting() {
            // No disk is mounted, and nothing is shared.
            if let Err(e) = self.apply_exports(false) {
                events(Event::Error(format!("network sharing: {e}")));
            }
            return;
        }
        self.refill_settings();
        self.mount_shares(events);
        self.mount_snapshots();
        if let Err(e) = self.apply_exports(true) {
            events(Event::Error(format!("network sharing: {e}")));
        }
    }

    /// Writes the Samba and NFS configurations for the mounted shares (or,
    /// if not `live`, for none), and has them reloaded if they changed.
    fn apply_exports(&self, live: bool) -> std::result::Result<(), String> {
        if self.mount_root.is_none() {
            return Ok(());
        }
        let shares: Vec<(ShareConfig, PathBuf)> = if live {
            let user_root = self.user_root().expect("mount root set");
            self.share_configs()?
                .into_iter()
                .map(|(c, _)| {
                    let point = user_root.join(&c.name);
                    (c, point)
                })
                .filter(|(_, p)| crate::shares::is_mount_point(p))
                .collect()
        } else {
            Vec::new()
        };
        let own = if live {
            self.user_folders(&shares)?
        } else {
            Vec::new()
        };
        let smb: Vec<String> = shares
            .iter()
            .filter(|(c, _)| c.smb.security != crate::exports::SmbSecurity::Off)
            .map(|(c, _)| c.name.clone())
            .chain(own.iter().map(|(u, _)| u.clone()))
            .collect();
        let nfs_used = shares.iter().any(|(c, _)| !c.nfs.hosts.trim().is_empty());
        let mut problems = Vec::new();
        let mut last = self.smb_shares.lock().unwrap();
        // Samba: only touch its files once Paritas has something to share.
        if !smb.is_empty() || !last.is_empty() || self.smb_conf.exists() {
            match crate::exports::write_if_changed(
                &self.smb_conf,
                &crate::exports::smb_conf(&shares, &own, &self.shown_snapshots()),
            ) {
                Ok(true) => {
                    let closed: Vec<String> =
                        last.iter().filter(|n| !smb.contains(n)).cloned().collect();
                    if let Err(e) = crate::exports::reload_smb(&closed) {
                        problems.push(e);
                    }
                }
                Ok(false) => {}
                Err(e) => problems.push(e),
            }
        }
        *last = smb;
        if let Err(e) = crate::exports::announce_time_machine(&shares) {
            problems.push(e);
        }
        if nfs_used || self.exports.exists() {
            let (uid, gid) = crate::exports::anon_ids();
            match crate::exports::write_if_changed(
                &self.exports,
                &crate::exports::exports(&shares, uid, gid),
            ) {
                Ok(true) => {
                    if let Err(e) = crate::exports::reload_nfs() {
                        problems.push(e);
                    }
                }
                Ok(false) => {}
                Err(e) => problems.push(e),
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// Why a share's network sharing may not work.
    fn export_warnings(&self, config: &ShareConfig) -> Vec<String> {
        use crate::exports::{SMB_MAIN_CONF, SmbSecurity, installed, smb_included};
        let mut warnings = Vec::new();
        if config.smb.security != SmbSecurity::Off {
            if !installed("smbd") {
                warnings.push("Samba is not installed (apt install samba)".into());
            } else if !std::fs::read_to_string(SMB_MAIN_CONF)
                .is_ok_and(|c| smb_included(&c, &self.smb_conf))
            {
                warnings.push(format!(
                    "{SMB_MAIN_CONF} does not include {}: add `include = {}` to its [global] section",
                    self.smb_conf.display(),
                    self.smb_conf.display()
                ));
            }
        }
        if !config.nfs.hosts.trim().is_empty() && !installed("exportfs") {
            warnings.push("the NFS server is not installed (apt install nfs-kernel-server)".into());
        }
        warnings
    }

    fn remove_user(&self, name: &str) -> std::result::Result<String, String> {
        crate::users::remove(name)?;
        let own = SharesFile::load(&self.shares_file)?.user_shares.is_some();
        if drop_user_from_shares(&self.shares_file, name)? || own {
            self.apply_exports(true)?;
        }
        Ok(format!("user {name} removed"))
    }

    fn add_user(&self, name: &str, password: &str) -> std::result::Result<String, String> {
        crate::users::add(name, password)?;
        if SharesFile::load(&self.shares_file)?.user_shares.is_some() {
            self.apply_exports(true)
                .map_err(|e| format!("user {name} added, but their own share is not: {e}"))?;
            return Ok(format!("user {name} added, with a share of their own"));
        }
        Ok(format!("user {name} added"))
    }

    /// Each user's own share, while users have one (see
    /// [`SharesFile::user_shares`]) and its share is mounted: their name and
    /// their folder in it, made if missing. A user named as a share gets
    /// none, as the share has the name.
    fn user_folders(
        &self,
        mounted: &[(ShareConfig, PathBuf)],
    ) -> std::result::Result<Vec<(String, PathBuf)>, String> {
        let Some(share) = SharesFile::load(&self.shares_file)?.user_shares else {
            return Ok(Vec::new());
        };
        let Some((_, point)) = mounted.iter().find(|(c, _)| c.name == share) else {
            return Ok(Vec::new());
        };
        let mut own = Vec::new();
        for user in crate::users::list()? {
            if mounted
                .iter()
                .any(|(c, _)| c.name.eq_ignore_ascii_case(&user))
            {
                eprintln!("paritasd: user {user} has no share of their own: a share has that name");
                continue;
            }
            let folder = point.join(&user);
            crate::shares::make_user_dir(&folder, &user)?;
            own.push((user, folder));
        }
        Ok(own)
    }

    fn set_user_shares(&self, share: Option<String>) -> std::result::Result<String, String> {
        let mut file = SharesFile::load(&self.shares_file)?;
        if let Some(name) = &share {
            crate::shares::check_name(name)?;
            if !self.share_configs()?.iter().any(|(c, _)| &c.name == name) {
                return Err(format!("there is no share {name}"));
            }
        }
        file.user_shares = share.clone();
        file.save(&self.shares_file)?;
        self.apply_exports(true)?;
        Ok(match share {
            Some(name) => format!("each user has a share of their own, a folder in share {name}"),
            None => "users have no share of their own (their folders and files stay)".into(),
        })
    }

    fn mount_shares(&self, events: &mut impl FnMut(Event)) {
        let Some(user_root) = self.user_root() else {
            return;
        };
        let mut errors = self.share_errors.lock().unwrap();
        let shares = match self.share_configs() {
            Ok(s) => s,
            Err(e) => {
                events(Event::Error(format!("shares not mounted: {e}")));
                return;
            }
        };
        if shares.is_empty() {
            return;
        }
        if let Err(e) = crate::shares::mount_user_root(&user_root) {
            events(Event::Error(format!("shares not mounted: {e}")));
            return;
        }
        errors.clear();
        for (config, _) in shares {
            let point = user_root.join(&config.name);
            let result = self.branches(&config);
            let result = result.inspect_err(|_| {
                if crate::shares::is_mount_point(&point) {
                    if let Err(e) = crate::shares::show_nothing(&point) {
                        eprintln!("paritasd: share {}: {e}", config.name);
                    }
                }
            });
            let result = result.and_then(|branches| {
                if crate::shares::is_mount_point(&point) {
                    crate::shares::update(&config, &branches, &point).map(|()| false)
                } else {
                    crate::shares::make_dir(&point)?;
                    crate::shares::mount(&config, &branches, &point).map(|()| true)
                }
            });
            match result {
                Ok(true) => events(Event::ShareMounted {
                    name: config.name.clone(),
                    point,
                }),
                Ok(false) => {}
                Err(e) => {
                    events(Event::Error(format!(
                        "share {}: not mounted: {e}",
                        config.name
                    )));
                    errors.insert(config.name, e);
                }
            }
        }
    }

    fn shares(&self) -> Vec<ShareStatus> {
        let Ok(shares) = self.share_configs() else {
            return Vec::new();
        };
        let errors = self.share_errors.lock().unwrap().clone();
        let disks = self.mounted_disks();
        let cache = self.cache_point();
        let pools = self.mounted_pools();
        shares
            .into_iter()
            .map(|(config, configured)| {
                let point = self.user_root().map(|r| r.join(&config.name));
                let mut mount_point = point.filter(|p| crate::shares::is_mount_point(p));
                let on_cache = cache
                    .as_ref()
                    .is_some_and(|c| crate::shares::host_path(&c.join(&config.name)).is_dir());
                let (size, counting) = self.sizes.of(&config.name);
                let mut error = errors.get(&config.name).cloned();
                if let Some(uuid) = &config.pool {
                    if !on_cache && !pools.iter().any(|(p, _)| p.uuid == *uuid) {
                        // Mounted, and nothing can be written there.
                        mount_point = None;
                        error = Some(match self.pools_kept().get(uuid) {
                            Some(pool) => format!("its pool {} is not in use", pool.name),
                            None => "its pool is not known here".into(),
                        });
                    }
                } else if !on_cache && self.array_of(&config).is_none() {
                    // Mounted, with no disk in it.
                    mount_point = None;
                    let known = crate::arrays::ArraysFile::load(&crate::arrays::file_beside(
                        &self.shares_file,
                    ));
                    let known = known.unwrap_or_default().arrays.into_iter();
                    let mut its = known.filter(|k| Some(&k.uuid) == config.array.as_ref());
                    error = Some(match its.next() {
                        Some(its) => format!("its array {} is stopped", its.name),
                        None => "its array is not known here".into(),
                    });
                }
                ShareStatus {
                    size,
                    counting,
                    on_disks: on_cache
                        .then(|| "cache".to_string())
                        .into_iter()
                        .chain(
                            disks
                                .iter()
                                .filter(|(_, d)| {
                                    crate::shares::host_path(&d.join(&config.name)).is_dir()
                                })
                                .map(|(slot, _)| member_name(Member::Data(*slot))),
                        )
                        .chain(
                            pools
                                .iter()
                                .filter(|(_, d)| {
                                    crate::shares::host_path(&d.join(&config.name)).is_dir()
                                })
                                .map(|(pool, _)| pool.name.clone()),
                        )
                        .collect(),
                    space: mount_point.as_deref().and_then(crate::fs::space),
                    warnings: self.export_warnings(&config),
                    mount_point,
                    error,
                    configured,
                    config,
                }
            })
            .collect()
    }

    /// Sets the share of Docker's projects to stay on the cache, or no more.
    /// It is kept there anyway while Docker's data is (see
    /// [`Self::share_configs`]), but a version before that was possible,
    /// gone back to, knows it from the share's own setting only.
    fn mark_appdata(&self, on_cache: bool) -> std::result::Result<(), String> {
        use crate::cache::CacheMode;
        let mut file = SharesFile::load(&self.shares_file)?;
        let name = crate::docker::APPDATA;
        let mut config = file.get(name).cloned().unwrap_or_else(|| ShareConfig {
            name: name.into(),
            ..ShareConfig::default()
        });
        let wanted = match (on_cache, config.cache) {
            (true, _) => CacheMode::Only,
            (false, CacheMode::Only) => CacheMode::No,
            (false, other) => other,
        };
        if config.cache == wanted {
            return Ok(());
        }
        config.cache = wanted;
        file.put(config);
        file.save(&self.shares_file)
    }

    fn save_share(&self, mut config: ShareConfig) -> std::result::Result<String, String> {
        crate::shares::check_name(&config.name)?;
        crate::exports::check(&config)?;
        let users = crate::users::list()?;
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
        if self.mount_root.is_none() {
            return Err("shares need the disks mounted (paritas serve without --no-mount)".into());
        }
        if let Some(name) = config.pool.clone() {
            let file =
                crate::pools::PoolsFile::load(&crate::pools::file_beside(&self.shares_file))?;
            let pool = file.get(&name);
            let pool = pool.ok_or_else(|| format!("there is no pool {name}"))?;
            if self.pool_point(pool).is_none() {
                return Err(format!("the pool {} is not in use", pool.name));
            }
            if config.cache != crate::cache::CacheMode::No {
                return Err(
                    "a share in a pool does not use the cache: a pool is fast itself".into(),
                );
            }
            config.pool = Some(pool.uuid.clone());
            // Neither means anything there.
            (config.array, config.disks) = (None, None);
        }
        // Given by name or UUID, kept by UUID; the first one needs none, so
        // that a version for one array reads the settings as they always were.
        let one = match config.array.as_deref() {
            None => Arc::clone(&self.main),
            Some(name) => self.called(name)?,
        };
        config.array = one.beside.is_some().then(|| one.array.uuid());
        if let Some(disks) = &config.disks {
            if disks.is_empty() {
                return Err("a share needs at least one disk".into());
            }
            let its = crate::arrays::slots(&one.array.superblock());
            if let Some(n) = disks.iter().find(|n| {
                let slot = n.wrapping_sub(1);
                self.has_slot(slot) && !its.contains(&slot)
            }) {
                return Err(format!(
                    "disk {n} belongs to another array: a share uses the disks of its own"
                ));
            }
            for n in disks {
                if *n == 0 || !self.has_slot(*n - 1) {
                    return Err(format!("there is no disk {n}"));
                }
            }
            if self.closed_slot().is_some_and(|s| *disks == [s + 1]) {
                return Err(format!(
                    "disk {} is being emptied and takes no new files: let the share use another \
                     disk too",
                    disks[0]
                ));
            }
        }
        if self.stop.load(Ordering::SeqCst) || self.finished.load(Ordering::SeqCst) {
            return Err("the array is stopping".into());
        }
        let mut file = SharesFile::load(&self.shares_file)?;
        let new = file.get(&config.name).is_none();
        let name = config.name.clone();
        file.put(config);
        file.save(&self.shares_file)?;
        let mut problems = Vec::new();
        self.sync_shares(&mut |e| {
            if let Event::Error(e) = e {
                problems.push(e)
            }
        });
        if let Some(e) = self.share_errors.lock().unwrap().get(&name) {
            return Err(format!("share {name} saved, but not mounted: {e}"));
        }
        let point = self.user_root().expect("checked").join(&name);
        let message = if new {
            format!("share {name} created: {}", point.display())
        } else {
            format!("share {name} updated")
        };
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    fn remove_share(&self, name: &str, delete_files: bool) -> std::result::Result<String, String> {
        // A name that could reach outside a disk's root never gets this far.
        crate::shares::check_name(name)?;
        let mut file = SharesFile::load(&self.shares_file)?;
        let away = self.disks_away();
        if delete_files && !away.is_empty() {
            return Err(format!(
                "{} not in use now, and files of the share may be there, which would come back with \
                 it: delete the share after that",
                match away.as_slice() {
                    [one] => format!("{one} is"),
                    some => format!("{} are", crate::names::list(some)),
                }
            ));
        }
        let disks = self.mounted_disks();
        let folders: Vec<PathBuf> = self
            .cache_point()
            .into_iter()
            .chain(disks.iter().map(|(_, d)| d.clone()))
            .chain(self.mounted_pools().into_iter().map(|(_, d)| d))
            .map(|d| d.join(name))
            .filter(|d| crate::shares::host_path(d).is_dir())
            .collect();
        if file.get(name).is_none() && folders.is_empty() {
            return Err(format!("there is no share {name}"));
        }
        for dir in folders.iter().filter(|_| !delete_files) {
            let entries = std::fs::read_dir(crate::shares::host_path(dir))
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            if entries.count() > 0 {
                return Err(format!(
                    "share {name} is not empty ({} has files): move or delete them first",
                    dir.display()
                ));
            }
        }
        let _waiting = self.snapshots_wait();
        // Stop sharing it over the network first, so that no client holds
        // it; put its settings back if it cannot be unmounted.
        let old = file.get(name).cloned();
        file.remove(name);
        file.save(&self.shares_file)?;
        if let Err(e) = self.apply_exports(true) {
            eprintln!("paritasd: network sharing: {e}");
        }
        let _guard = self.share_errors.lock().unwrap();
        if let Some(point) = self.user_root().map(|r| r.join(name)) {
            if crate::shares::is_mount_point(&point) {
                if let Err(e) = unmount_busy(&point) {
                    drop(_guard);
                    if let Some(old) = old {
                        file.put(old);
                        file.save(&self.shares_file)?;
                        let _ = self.apply_exports(true);
                    }
                    return Err(e);
                }
            }
            let _ = std::fs::remove_dir(crate::shares::host_path(&point));
        }
        self.forget_snapshots(name)?;
        for dir in &folders {
            let host = crate::shares::host_path(dir);
            // remove_dir_all does not follow symbolic links out of it.
            let removed = if delete_files {
                std::fs::remove_dir_all(&host)
            } else {
                std::fs::remove_dir(&host)
            };
            removed.map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let message = if delete_files && !folders.is_empty() {
            format!(
                "share {name} removed, with its files on {}",
                plural_disks(folders.len())
            )
        } else {
            format!("share {name} removed")
        };
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    /// The data disks that are not mounted, and may have files of the shares:
    /// what is on them could not be read, or is a filesystem. Not one that is
    /// taken out of the array.
    fn disks_away(&self) -> Vec<String> {
        let mounted = self.mounted_disks();
        let checked = self.fs_check_running().map(|(slot, _)| slot);
        let leaving = self.leaving.lock().unwrap();
        let states = self.filesystems.lock().unwrap();
        self.devices()
            .iter()
            .map(|(slot, _)| *slot)
            .filter(|slot| !mounted.iter().any(|(s, _)| s == slot))
            .filter(|slot| !leaving.contains(slot) || checked == Some(*slot))
            .filter(|slot| {
                states
                    .get(slot)
                    .is_none_or(|s| s.contents.is_some() || s.unknown || s.error.is_some())
            })
            .map(|slot| member_name(Member::Data(slot)))
            .chain(
                self.pools_kept()
                    .pools
                    .iter()
                    .filter(|p| self.pool_point(p).is_none())
                    .map(|p| format!("the pool {}", p.name)),
            )
            .collect()
    }

    /// Gives share `name` the name `to`: unmounted, its folder renamed on
    /// each disk, and shared again. All folders have the old name again if one
    /// cannot be renamed.
    fn rename_share(&self, name: &str, to: &str) -> std::result::Result<String, String> {
        crate::shares::check_name(name)?;
        crate::shares::check_name(to)?;
        if name == to {
            return Err(format!("the share's name is {name} already"));
        }
        if self.options.mover.is_running() || self.mover_wanted.load(Ordering::SeqCst) {
            return Err("the cache's mover is running: stop it, or wait for it, first".into());
        }
        if self
            .emptying()
            .is_some_and(|s| s.phase == crate::empty::Phase::Moving)
        {
            return Err("a disk is being emptied: that has to end first".into());
        }
        if let Some((slot, _)) = self.fs_check_running() {
            return Err(format!(
                "{} is being checked, and its folder has to be renamed too: that has to end first",
                member_name(Member::Data(slot))
            ));
        }
        let shares = self.share_configs()?;
        if !shares.iter().any(|(c, _)| c.name == name) {
            return Err(format!("there is no share {name}"));
        }
        // Samba tells no difference between upper and lower case.
        if let Some((c, _)) = shares
            .iter()
            .find(|(c, _)| c.name.eq_ignore_ascii_case(to) && c.name != name)
        {
            return Err(format!("there is a share {} already", c.name));
        }
        // A disk that is not there now would keep the old name, and its files
        // would come back as another share.
        let away = self.disks_away();
        if !away.is_empty() {
            return Err(format!(
                "{} is not mounted, and may have files of the share: that has to be put right first",
                crate::names::list(&away)
            ));
        }
        if self.cache_config().is_some() && self.cache_point().is_none() {
            return Err(
                "the cache is not mounted, and may have files of the share: that has to be put \
                 right first"
                    .into(),
            );
        }
        let places: Vec<PathBuf> = self
            .cache_point()
            .into_iter()
            .chain(self.mounted_disks().into_iter().map(|(_, d)| d))
            .chain(self.mounted_pools().into_iter().map(|(_, d)| d))
            .map(|d| crate::shares::host_path(&d))
            .collect();
        if let Some(taken) = places
            .iter()
            .find(|d| d.join(to).symlink_metadata().is_ok())
        {
            // The same name in other letters is this share's own folder only
            // on a filesystem that tells no difference: none here does.
            return Err(format!("{} is there already", taken.join(to).display()));
        }
        let _waiting = self.snapshots_wait();
        // No longer shared, then unmounted: as it was if someone uses it.
        let old = SharesFile::load(&self.shares_file)?;
        let mut file = old.clone();
        file.remove(name);
        file.save(&self.shares_file)?;
        let back = |why: String| {
            if let Err(e) = old.save(&self.shares_file) {
                eprintln!("paritasd: {e}");
            }
            self.sync_shares_quietly();
            Err(why)
        };
        if let Err(e) = self.apply_exports(true) {
            eprintln!("paritasd: network sharing: {e}");
        }
        {
            let _guard = self.share_errors.lock().unwrap();
            if let Some(point) = self.user_root().map(|r| r.join(name)) {
                if crate::shares::is_mount_point(&point) {
                    if let Err(why) = unmount_busy(&point) {
                        drop(_guard);
                        return back(why);
                    }
                }
                let _ = std::fs::remove_dir(crate::shares::host_path(&point));
            }
        }
        let mut done: Vec<&PathBuf> = Vec::new();
        for place in &places {
            if !place.join(name).is_dir() {
                continue;
            }
            if let Err(e) = std::fs::rename(place.join(name), place.join(to)) {
                for d in done {
                    if let Err(e) = std::fs::rename(d.join(to), d.join(name)) {
                        eprintln!("paritasd: {}: {e}", d.join(to).display());
                    }
                }
                return back(format!("{}: {e}", place.join(name).display()));
            }
            done.push(place);
        }
        let mut file = old.clone();
        if let Some(mut config) = old.get(name).cloned() {
            file.remove(name);
            config.name = to.into();
            file.put(config);
        }
        if file.user_shares.as_deref() == Some(name) {
            file.user_shares = Some(to.into());
        }
        self.rename_snapshots(name, to);
        // The folders have their new names: without this, the share has its
        // files and the default settings.
        let kept = file.save(&self.shares_file);
        self.sync_shares_quietly();
        kept?;
        let message = format!(
            "share {name} is {to} now: computers that use it have to open it by that name, and what \
             names /mnt/user/{name} on this server (Docker projects, machines) has to be changed"
        );
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    /// Unmounts every share and `/mnt/user`. If a share is busy, mounts the
    /// others again and says why.
    fn unmount_shares(&self) -> std::result::Result<(), String> {
        let Some(user_root) = self.user_root() else {
            return Ok(());
        };
        // Stop sharing over the network first, so that no client holds a
        // share.
        if let Err(e) = self.apply_exports(false) {
            eprintln!("paritasd: network sharing: {e}");
        }
        let points: Vec<PathBuf> = std::fs::read_to_string("/proc/1/mountinfo")
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split(' ').nth(4).map(crate::fs::unescape))
            .map(PathBuf::from)
            .filter(|p| {
                let snapshots = user_root.with_file_name(snapping::VIEW);
                p.parent() == Some(user_root.as_path()) || p.parent() == Some(&snapshots)
            })
            .collect();
        for point in points {
            if let Err(why) = unmount_busy(&point) {
                self.sync_shares(&mut |_| {});
                return Err(why);
            }
        }
        if crate::shares::is_mount_point(&user_root) {
            crate::fs::unmount(&user_root)?;
        }
        Ok(())
    }

    /// Unmounts the filesystems mounted under the mount root, before
    /// stopping. If one is busy, mounts again those already unmounted and
    /// says why.
    fn unmount_all(&self) -> std::result::Result<(), String> {
        let Some(root) = &self.mount_root else {
            return Ok(());
        };
        let _waiting = self.snapshots_wait();
        self.unmount_shares()?;
        // What copies to the other half gives up first: it holds the cache.
        let since = Instant::now();
        while self.mirror_busy() && since.elapsed() < Duration::from_secs(20) {
            thread::sleep(Duration::from_millis(200));
        }
        if let Err(why) = self.unmount_pools() {
            self.mount_pools(&mut |_| {});
            self.sync_shares(&mut |_| {});
            return Err(why);
        }
        if let Some(point) = self.cache_point() {
            if let Err(why) = unmount_busy(&point) {
                self.mount_pools(&mut |_| {});
                self.sync_shares(&mut |_| {});
                return Err(why);
            }
        }
        let mut done: Vec<(usize, &PathBuf)> = Vec::new();
        let devices = self.devices();
        for (slot, path) in &devices {
            let point = crate::fs::mount_point(root, *slot);
            if !crate::fs::mount_points(&device_name(path)).contains(&point) {
                continue;
            }
            if let Err(why) = unmount_busy(&point) {
                for (slot, path) in done {
                    let _ = self.probe_and_mount(slot, path);
                }
                self.mount_cache(&mut |_| {});
                self.mount_pools(&mut |_| {});
                self.sync_shares(&mut |_| {});
                return Err(why);
            }
            done.push((*slot, path));
        }
        Ok(())
    }

    fn replace(
        &self,
        member: &str,
        disk: &Path,
        force: bool,
    ) -> std::result::Result<String, String> {
        let (one, member) = self.member(member)?;
        if !force {
            check_replacement_disk(disk, one.array.superblock().array_uuid, member)
                .map_err(|e| e.to_string())?;
        }
        // Named by its device from now on, as after a start, however it was
        // named here (/dev/disk/by-id/…).
        let disk = &std::fs::canonicalize(disk).map_err(|e| format!("{}: {e}", disk.display()))?;
        let dev = BlockDevice::open(disk, true).map_err(|e| e.to_string())?;
        // Rebuilt from parity in doubt there: kept and told (see
        // crate::suspect), as nothing could tell later.
        let doubted = match member {
            Member::Data(_) => crate::suspect::within(
                &one.array.doubted_ranges(),
                one.array
                    .superblock()
                    .members
                    .iter()
                    .find(|e| e.member == member)
                    .map_or(0, |e| e.data_region_bytes),
            ),
            Member::Parity(_) => Vec::new(),
        };
        one.array.replace(member, dev).map_err(|e| e.to_string())?;
        // The old disk's health is not the new one's: drop it, and read the
        // new disk now rather than at the next reading.
        self.options
            .health
            .lock()
            .unwrap()
            .remove(&one.name_of(member));
        read_health(&[(one.name_of(member), disk.to_path_buf())], self.options);
        let mut message = format!(
            "{} replaced by {}; {}",
            one.name_of(member),
            disk.display(),
            if one.array.superblock().has_parity() {
                "rebuilding in the background"
            } else {
                "there is no parity disk to make its files from, so it is empty: format it to \
                 use it"
            }
        );
        if !doubted.is_empty() {
            let bytes: u64 = doubted.iter().map(|[a, b]| b - a).sum();
            self.options
                .suspects
                .add(&member_name(member), doubted, crate::notify::now());
            let why = format!(
                "{} of {} is rebuilt from parity that a crash left in doubt (a write may have \
                 been under way while a disk was missing), so it may be wrong there. Once \
                 rebuilt, `paritas lost` lists the files using it: check them against a \
                 backup, then `paritas lost --checked {}`",
                crate::notify::human_bytes(bytes),
                member_name(member),
                member_name(member).replace(' ', "")
            );
            self.options.notifier.notify(
                crate::notify::Level::Warning,
                format!("Part of {} may be rebuilt wrong", member_name(member)),
                format!("{why}."),
            );
            message += &format!(". {why}");
        }
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    fn detach(&self, disk: &Path) -> std::result::Result<String, String> {
        let real = std::fs::canonicalize(disk).map_err(|e| format!("{}: {e}", disk.display()))?;
        for (member, path) in self.members() {
            if std::fs::canonicalize(&path).is_ok_and(|p| p == real) {
                return Err(format!(
                    "{} is {} of the running array; it cannot be detached",
                    disk.display(),
                    member_name(member)
                ));
            }
        }
        let message = crate::hotplug::spin_down_and_detach(disk).map_err(|e| e.to_string())?;
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    fn request_stop(&self, exit: bool) -> std::result::Result<String, String> {
        *self.refused.lock().unwrap() = None;
        if exit {
            self.exit.store(true, Ordering::SeqCst);
        }
        self.stop.store(true, Ordering::SeqCst);
        let asked = Instant::now();
        while asked.elapsed() < STOP_WAIT {
            if self.finished.load(Ordering::SeqCst) {
                return Ok("stopping: the array devices are being removed".into());
            }
            if let Some(why) = self.refused.lock().unwrap().take() {
                return Err(why);
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok("stop requested".into())
    }
}

/// Something that happened while serving, for the caller to show.
#[derive(Debug)]
pub enum Event {
    /// A share was mounted.
    ShareMounted {
        /// Its name.
        name: String,
        /// Where.
        point: PathBuf,
    },
    /// A device's filesystem was mounted.
    Mounted {
        /// The data slot.
        slot: usize,
        /// Where.
        point: PathBuf,
    },
    /// A device is ready.
    Started {
        /// The data slot.
        slot: usize,
        /// Its block device.
        device: PathBuf,
        /// Its size in bytes.
        bytes: u64,
        /// Whether its disk is missing, so it is emulated from parity.
        emulated: bool,
    },
    /// An operation made progress.
    Step(crate::runtime::StepReport),
    /// Stopping was asked for but refused.
    StopRefused(String),
    /// A background task failed; serving continues.
    Error(String),
    /// The array is stopped; the server waits for a start.
    Waiting,
    /// Something worth a line in the log.
    Note(String),
}

fn errno(e: &Error) -> i32 {
    match e {
        Error::Invalid(_) => -libc::EINVAL,
        _ => -libc::EIO,
    }
}

/// One request, as handed to a worker.
struct Job {
    tag: u16,
    op: u32,
    fua: bool,
    offset: u64,
    bytes: usize,
    /// The tag's I/O buffer. Between fetching a request and committing its
    /// result, it belongs to whoever handles the request.
    buf: *mut u8,
    buf_len: usize,
}

// SAFETY: `buf` is used by one thread at a time (see `Job::buf`).
unsafe impl Send for Job {}

/// Runs one request. Returns the byte count or a negative errno.
fn handle(array: &Array, slot: usize, job: &Job) -> i32 {
    if job.bytes > job.buf_len {
        return -libc::EINVAL;
    }
    // SAFETY: see `Job::buf`.
    let buf = unsafe { std::slice::from_raw_parts_mut(job.buf, job.bytes) };
    let result = match job.op {
        libublk::sys::UBLK_IO_OP_READ => array.read(slot, job.offset, buf),
        libublk::sys::UBLK_IO_OP_WRITE => array.write(slot, job.offset, buf, job.fua),
        libublk::sys::UBLK_IO_OP_FLUSH => array.flush(slot),
        _ => return -libc::EOPNOTSUPP,
    };
    match result {
        Ok(()) => job.bytes as i32,
        Err(e) => {
            let what = match job.op {
                libublk::sys::UBLK_IO_OP_READ => "read",
                libublk::sys::UBLK_IO_OP_WRITE => "write",
                _ => "flush",
            };
            // A flush is of all of it.
            let of = if job.bytes > 0 {
                format!(" of {} bytes at {}", job.bytes, job.offset)
            } else {
                String::new()
            };
            eprintln!("paritasd: disk {}: {what}{of} failed: {e}", slot + 1);
            errno(&e)
        }
    }
}

/// Marks a target completion of the queue's eventfd read.
const WAKE_TAG: u16 = u16::MAX;

/// An eventfd that workers signal when results are ready.
struct EventFd(std::os::fd::OwnedFd);

impl EventFd {
    fn new() -> Result<EventFd> {
        use std::os::fd::FromRawFd;
        // SAFETY: plain system call; the result is checked.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
        if fd < 0 {
            return Err(Error::State(format!(
                "cannot create an eventfd: {}",
                std::io::Error::last_os_error()
            )));
        }
        // SAFETY: a new descriptor owned by nothing else.
        Ok(EventFd(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }))
    }

    fn signal(&self) {
        use std::os::fd::AsRawFd;
        let one = 1u64.to_ne_bytes();
        // SAFETY: writes 8 bytes from a valid buffer.
        unsafe { libc::write(self.0.as_raw_fd(), one.as_ptr().cast(), 8) };
    }
}

/// Queues a read of the eventfd on the queue's ring; it completes (as a
/// target I/O with tag [`WAKE_TAG`]) when a worker signals.
/// `counter` must stay valid until the queue's ring is gone.
fn arm(q: &UblkQueue, efd: &EventFd, counter: *mut u8) {
    use io_uring::{opcode, types};
    use std::os::fd::AsRawFd;
    let sqe = opcode::Read::new(types::Fd(efd.0.as_raw_fd()), counter, 8)
        .build()
        .user_data(UblkIOCtx::build_user_data(WAKE_TAG, 0, 0, true));
    if let Err(e) = q.ublk_submit_sqe_sync(sqe) {
        eprintln!("paritasd: cannot wait for request completions: {e}");
    }
}

/// Runs one queue of one device until the device stops. Requests are run by
/// worker threads, since the parity engine blocks on member I/O; results
/// come back through a channel and an eventfd that wakes the queue's ring.
fn run_queue(array: &Arc<Array>, slot: usize, qid: u16, dev: &UblkDev, workers: usize) {
    let efd = match EventFd::new() {
        Ok(e) => Arc::new(e),
        Err(e) => {
            eprintln!("paritasd: disk {}: {e}", slot + 1);
            return;
        }
    };
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let job_rx = Arc::new(std::sync::Mutex::new(job_rx));
    let (done_tx, done_rx) = mpsc::channel::<(u16, i32)>();
    let pool: Vec<_> = (0..workers)
        .map(|_| {
            let (array, job_rx, done_tx, efd) =
                (array.clone(), job_rx.clone(), done_tx.clone(), efd.clone());
            thread::spawn(move || {
                loop {
                    let job = job_rx.lock().unwrap().recv();
                    let Ok(job) = job else { break };
                    let res = handle(&array, slot, &job);
                    if done_tx.send((job.tag, res)).is_err() {
                        break;
                    }
                    efd.signal();
                }
            })
        })
        .collect();
    drop(done_tx);

    // Where the eventfd reads land. Declared before the queue, so it
    // outlives the queue's ring and any read still pending in it.
    let mut counter = Box::new([0u8; 8]);
    let counter_ptr = counter.as_mut_ptr();
    let bufs = Rc::new(dev.alloc_queue_io_bufs());
    let handler_bufs = bufs.clone();
    let handler_efd = efd.clone();
    let handler = move |q: &UblkQueue, tag: u16, ctx: &UblkIOCtx| {
        if ctx.is_tgt_io() {
            if tag == WAKE_TAG {
                for (tag, res) in done_rx.try_iter() {
                    let buf = BufDesc::Slice(handler_bufs[tag as usize].as_slice());
                    if let Err(e) = q.complete_io_cmd_unified(tag, buf, Ok(UblkIORes::Result(res)))
                    {
                        eprintln!(
                            "paritasd: disk {}: completing a request failed: {e}",
                            slot + 1
                        );
                    }
                }
                arm(q, &handler_efd, counter_ptr);
            }
            return;
        }
        let iod = q.get_iod(tag);
        let io_buf = &handler_bufs[tag as usize];
        let job = Job {
            tag,
            op: iod.op_flags & 0xff,
            fua: iod.op_flags & libublk::sys::UBLK_IO_F_FUA != 0,
            offset: iod.start_sector << 9,
            bytes: (iod.nr_sectors << 9) as usize,
            buf: io_buf.as_mut_ptr(),
            buf_len: io_buf.len(),
        };
        if job_tx.send(job).is_err() {
            let buf = BufDesc::Slice(io_buf.as_slice());
            let _ = q.complete_io_cmd_unified(tag, buf, Ok(UblkIORes::Result(-libc::EIO)));
        }
    };
    match UblkQueue::new(qid, dev)
        .and_then(|q| q.submit_fetch_commands_unified(BufDescList::Slices(Some(&bufs))))
    {
        Ok(queue) => {
            arm(&queue, &efd, counter_ptr);
            queue.wait_and_handle_io(handler);
        }
        Err(e) => eprintln!(
            "paritasd: disk {}: queue {qid} failed to start: {e}",
            slot + 1
        ),
    }
    // The handler (and with it the job sender) is gone: workers finish
    // their current request and exit.
    for w in pool {
        let _ = w.join();
    }
    drop(counter);
}

/// How long to keep trying to create a device whose id is still taken (as
/// while the devices of a server that just exited are being removed).
const ADD_RETRY: Duration = Duration::from_secs(5);

/// How long a dead device may be held before it is said to be in the way.
const LETS_GO: Duration = Duration::from_secs(30);

/// A ublk error, with the system error behind it (libublk's own message
/// leaves it out).
fn ublk_error(e: &libublk::UblkError) -> String {
    match e {
        libublk::UblkError::UringIOError(code) => {
            format!("{} ({e})", std::io::Error::from_raw_os_error(code.abs()))
        }
        other => other.to_string(),
    }
}

pub use takeover::{give_up as give_up_devices, left as devices_left};

/// Serves one slot: creates its device, or goes on with the one a server that
/// died left (`taken`), and runs it until it is stopped.
fn serve_slot(
    array: Arc<Array>,
    info: SlotInfo,
    queues: u16,
    taken: bool,
    ready: mpsc::Sender<Result<u32>>,
) {
    let fail = |what: &str, e: libublk::UblkError| {
        Error::State(format!(
            "disk {}: {what}: {}",
            info.slot + 1,
            ublk_error(&e)
        ))
    };
    let build = || {
        UblkCtrlBuilder::default()
            .name("paritas")
            .id(info.slot as i32)
            .nr_queues(queues)
            .depth(QUEUE_DEPTH)
            .io_buf_bytes(IO_BUF_BYTES)
            .ctrl_flags(takeover::FLAGS)
            .dev_flags(if taken {
                UblkFlags::UBLK_DEV_F_RECOVER_DEV
            } else {
                UblkFlags::UBLK_DEV_F_ADD_DEV
            })
            .build()
    };
    let first = Instant::now();
    while !taken && takeover::occupied(info.slot) {
        if first.elapsed() > LETS_GO {
            let _ = ready.send(Err(Error::State(format!(
                "the device /dev/ublkb{0} of a server that ended is still held by a program that \
                 had its files open (such as a container, or a shell in /mnt/disk{1}): end that, or \
                 restart the system",
                info.slot,
                info.slot + 1
            ))));
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let ctrl = loop {
        match build() {
            Ok(c) => break c,
            Err(libublk::UblkError::UringIOError(code))
                if (code.abs() == libc::EEXIST || code.abs() == libc::EBUSY)
                    && first.elapsed() < ADD_RETRY =>
            {
                thread::sleep(Duration::from_millis(250));
            }
            Err(e) => {
                let _ = ready.send(Err(fail(
                    &format!(
                        "cannot create /dev/ublkb{} (is the ublk_drv module loaded, \
                         and is no other ublk device using that number?)",
                        info.slot
                    ),
                    e,
                )));
                return;
            }
        }
    };
    let block_shift = array.logical_block_size().trailing_zeros() as u8;
    let bytes = info.bytes;
    let tgt_init = move |dev: &mut UblkDev| {
        dev.set_default_params(bytes);
        let basic = &mut dev.tgt.params.basic;
        basic.attrs = libublk::sys::UBLK_ATTR_VOLATILE_CACHE | libublk::sys::UBLK_ATTR_FUA;
        basic.logical_bs_shift = block_shift;
        basic.physical_bs_shift = block_shift.max(12);
        basic.io_min_shift = block_shift.max(12);
        basic.io_opt_shift = block_shift.max(12);
        Ok(())
    };
    let slot = info.slot;
    let q_array = array.clone();
    let q_fn = move |qid: u16, dev: &UblkDev| run_queue(&q_array, slot, qid, dev, WORKERS);
    let started = ready.clone();
    let result = ctrl.run_target(tgt_init, q_fn, move |ctrl: &UblkCtrl| {
        let _ = started.send(Ok(ctrl.dev_info().dev_id));
    });
    if let Err(e) = result {
        let _ = ready.send(Err(fail("cannot start the device", e)));
    }
    let _ = ctrl.del_dev();
}

/// Whether the device `/dev/<name>` is in use other than by its own mount
/// at `ours`: mounted elsewhere in the system's mount namespace, or held by
/// another block device.
fn in_use(name: &str, ours: Option<&Path>) -> Option<String> {
    if let Some(point) = crate::fs::mount_points(name)
        .into_iter()
        .find(|p| Some(p.as_path()) != ours)
    {
        return Some(format!(
            "/dev/{name} is mounted on {}; unmount it",
            point.display()
        ));
    }
    let holders = std::fs::read_dir(format!("/sys/block/{name}/holders")).ok()?;
    let held: Vec<String> = holders
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        // What is opened of an encrypted disk is this server's own.
        .filter(|h| crate::fs::opened(name).is_none_or(|(dm, _)| dm != *h))
        .collect();
    (!held.is_empty()).then(|| format!("/dev/{name} is held by {}; remove it", held.join(", ")))
}

/// Unmounts `point`; if that fails, says why, naming the programs using it.
fn unmount_busy(point: &Path) -> std::result::Result<(), String> {
    crate::fs::unmount(point).map_err(|e| {
        let users = crate::fs::users_of(point);
        let inside = crate::fs::mounts_inside(point);
        if users.is_empty() && !inside.is_empty() {
            let inside: Vec<String> = inside.iter().map(|p| p.display().to_string()).collect();
            format!(
                "{} cannot be unmounted, as something is mounted in it: {}",
                point.display(),
                inside.join(", ")
            )
        } else if users.is_empty() {
            format!("{} cannot be unmounted: {e}", point.display())
        } else {
            format!(
                "{} is in use by {}; close what uses it{}",
                point.display(),
                users.join(", "),
                crate::open_files::open_there(point)
            )
        }
    })
}

/// Whether something (a mounted filesystem, device-mapper, a program) holds
/// `path` exclusively, so that it cannot be opened with `O_EXCL`.
fn held_exclusively(path: &Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_EXCL | libc::O_CLOEXEC)
        .open(path)
        .is_err_and(|e| e.raw_os_error() == Some(libc::EBUSY))
}

/// Moves this process into its own mount namespace, so that the array
/// devices being mounted elsewhere does not pin them in the daemon.
fn private_mounts() -> Result<()> {
    // SAFETY: plain system calls with valid arguments.
    unsafe {
        if libc::unshare(libc::CLONE_NEWNS) != 0 {
            return Err(Error::State(format!(
                "cannot create a mount namespace: {}",
                std::io::Error::last_os_error()
            )));
        }
        let root = c"/";
        if libc::mount(
            std::ptr::null(),
            root.as_ptr(),
            std::ptr::null(),
            libc::MS_REC | libc::MS_PRIVATE,
            std::ptr::null(),
        ) != 0
        {
            return Err(Error::State(format!(
                "cannot make mounts private: {}",
                std::io::Error::last_os_error()
            )));
        }
    }
    Ok(())
}

/// Makes an array ready to be served, and says which of its slots get a
/// device.
fn prepare(array: &Array, options: &ServeOptions, events: &mut impl FnMut(Event)) -> Vec<SlotInfo> {
    array.set_step_bytes(0); // one region per step while serving
    // Without parity nothing has to be rebuilt on a disk that is back: it is
    // in use before anything is mounted, or Docker looks for its data.
    if !array.superblock().has_parity() && !array.returning_members().is_empty() {
        match array.bring_back(|_, _| {}) {
            Ok(done) => tell_brought_back(&done, array, options, &[], events),
            Err(e) => events(Event::Error(format!("catching up failed: {e}"))),
        }
    }
    // A slot lost with more disks than parity covers gets no device: it
    // cannot be read, and nothing is to be written to it. Nor does one that
    // is being taken out. One whose disk is back can be read once that is up
    // to date, and is mounted then.
    let returning = array.returning_members();
    array
        .data_slots()
        .into_iter()
        .filter(|s| s.readable || returning.contains(&Member::Data(s.slot)))
        .filter(|s| !s.leaving)
        .collect()
}

/// Serves every data slot until a stop is asked for (through `server`, or
/// by setting `exit`) and no device is in use, running pending operations
/// in the background. Answers requests on `server` meanwhile. Returns the
/// array, with no I/O in progress, for the caller to stop. Expects to run
/// in its own mount namespace (see [`daemon`]).
///
/// `beside` are other arrays, with what they are called: served with it, and
/// given back after it.
pub fn serve(
    array: Array,
    beside: Vec<(Array, String)>,
    options: &ServeOptions,
    server: Option<&Server>,
    exit: &AtomicBool,
    mut events: impl FnMut(Event),
) -> Result<Vec<Array>> {
    let stop = &AtomicBool::new(false);
    crate::cache::ignore_lease_signal();
    let mut arrays = vec![(Arc::new(array), None)];
    arrays.extend(
        beside
            .into_iter()
            .map(|(a, name)| (Arc::new(a), Some(name))),
    );
    let slots: Vec<Vec<SlotInfo>> = arrays
        .iter()
        .map(|(array, _)| prepare(array, options, &mut events))
        .collect();

    let (ready_tx, ready_rx) = mpsc::channel();
    let queues = options.queues.max(1);
    let all: Vec<takeover::Slots<'_>> = arrays
        .iter()
        .zip(&slots)
        .map(|((array, _), slots)| (&**array, &slots[..]))
        .collect();
    // Those of a server that died: its mounts and shares go on with them.
    let taken = takeover::take(&all, queues);
    takeover::note(&all);
    let mut ones = Vec::new();
    for ((array, name), slots) in arrays.into_iter().zip(&slots) {
        let serving = adding::Serving {
            array: Arc::clone(&array),
            queues,
            threads: Mutex::default(),
        };
        for info in slots {
            serving.serve(*info, taken, ready_tx.clone())?;
        }
        let one = whose::One::new(array, serving, name, &options.checks);
        ones.push(Arc::new(one));
    }
    let slots: Vec<SlotInfo> = slots.into_iter().flatten().collect();
    drop(ready_tx);
    let mut started: Vec<u32> = Vec::new();
    let mut failure = None;
    for _ in &slots {
        match ready_rx.recv() {
            Ok(Ok(id)) => started.push(id),
            Ok(Err(e)) => {
                failure.get_or_insert(e);
            }
            Err(_) => break,
        }
    }
    started.sort_unstable();
    if taken && failure.is_none() {
        eprintln!("paritasd: went on with the devices of the server that died");
        // A share whose own program ended too is mounted anew.
        takeover::detach_dead();
    }
    for info in &slots {
        if started.contains(&(info.slot as u32)) {
            events(Event::Started {
                slot: info.slot,
                device: format!("/dev/ublkb{}", info.slot).into(),
                bytes: info.bytes,
                emulated: !info.present,
            });
        }
    }

    if failure.is_none() {
        let (hire, hired) = mpsc::channel();
        let others = ones.split_off(1);
        for one in &others {
            let _ = hire.send(Arc::clone(one));
        }
        let shared = Shared {
            main: Arc::clone(&ones[0]),
            beside: others.into(),
            starting_one: Mutex::new(()),
            locking: locking::Locking::default(),
            converting: converting::Live::default(),
            hire,
            disks: DiskCache::new(),
            options,
            stop,
            exit,
            refused: Mutex::new(None),
            finished: AtomicBool::new(false),
            devices: started
                .iter()
                .map(|&id| (id as usize, format!("/dev/ublkb{id}").into()))
                .collect::<Vec<_>>()
                .into(),
            mount_root: options.mount_root.clone(),
            filesystems: Mutex::new(BTreeMap::new()),
            formatting: Mutex::new(None),
            shares_file: options.shares_file.clone(),
            share_errors: Mutex::new(BTreeMap::new()),
            smb_conf: options.smb_conf.clone(),
            exports: options.exports.clone(),
            smb_shares: Mutex::new(Vec::new()),
            cache_found: Mutex::new((None, None)),
            mirror: Mutex::default(),
            pools: Mutex::default(),
            pools_file: Mutex::default(),
            pool_act: Mutex::default(),
            cache_unprotected: Mutex::new(None),
            mover_wanted: AtomicBool::new(false),
            moving: Mutex::new(()),
            doubles: Mutex::default(),
            doubles_wanted: AtomicBool::new(false),
            emptying_busy: AtomicBool::new(false),
            sums_busy: AtomicBool::new(false),
            undeleting: Mutex::default(),
            snapping: AtomicBool::new(false),
            snap_waits: AtomicUsize::new(0),
            snap_turn: Mutex::new(()),
            // What a crash left.
            snap_litter: AtomicBool::new(true),
            staying: AtomicBool::new(false),
            one_file: Mutex::new(()),
            hands: crate::hands::Orders::new(
                options.socket.as_ref().map(|s| s.with_extension("hands")),
            ),
            sizes: crate::sizes::Sizes::default(),
            fs_checks: Mutex::default(),
            walking: AtomicUsize::new(0),
            ready: AtomicBool::new(false),
            leaving: Mutex::default(),
        };
        for one in shared.arrays() {
            shared.remember_array(&one);
        }
        thread::scope(|s| {
            if let Some(server) = server {
                s.spawn(|| server.run(&shared.finished, |req| shared.handle(req)));
            }
            if let Some(interval) = options.health_interval {
                let shared = &shared;
                s.spawn(move || {
                    while !shared.finished.load(Ordering::SeqCst) {
                        let devices = shared.named();
                        read_health(&devices, options);
                        let mut in_use: Vec<PathBuf> =
                            devices.into_iter().map(|(_, p)| p).collect();
                        for (i, disk) in shared.cache_disks().into_iter().enumerate() {
                            let name = if i == 0 { "cache" } else { "cache 2" };
                            read_disk_health(name.into(), &disk, options);
                            in_use.push(disk);
                        }
                        for (name, disk) in shared.pool_disks() {
                            read_disk_health(name, &disk, options);
                            in_use.push(disk);
                        }
                        read_other_health(&in_use, options);
                        let read = Instant::now();
                        while read.elapsed() < interval && !shared.finished.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(500));
                        }
                    }
                });
            }
            {
                let shared = &shared;
                s.spawn(move || watch(shared));
            }
            {
                let shared = &shared;
                s.spawn(move || run_mover_when_due(shared));
                s.spawn(move || transfer_when_due(shared));
                s.spawn(move || emptying::run(shared));
                s.spawn(move || converting::run(shared));
                s.spawn(move || mirroring::run(shared));
                s.spawn(move || pooling::run(shared));
                s.spawn(move || mounting::run(shared));
                s.spawn(move || sending::run(shared));
                s.spawn(move || checksums::run(shared));
                s.spawn(move || undeleting::run(shared));
                s.spawn(move || counting::run(shared));
                s.spawn(move || fsck::run(shared));
                s.spawn(move || recycling::run(shared));
                s.spawn(move || snapping::run(shared));
                let main = Arc::clone(&shared.main);
                s.spawn(move || changing::run(shared, &main));
                s.spawn(move || {
                    // Newer container images: a registry may take its time.
                    let began = Instant::now();
                    let mut asking = Asking(None);
                    while !shared.finished.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(500));
                        if began.elapsed().as_secs() % 60 == 59 && !asking.is_running() {
                            // Not waited for when the array stops.
                            let docker = Arc::clone(&shared.options.docker);
                            asking = Asking(Some(thread::spawn(move || {
                                docker.watch_updates(now_secs());
                            })));
                        }
                    }
                });
                s.spawn(move || {
                    // Old copies of other servers: takes minutes at times.
                    while !shared.finished.load(Ordering::SeqCst) {
                        let ready = shared.ready.load(Ordering::SeqCst);
                        if let Some(shares) = shared.user_root().filter(|_| ready) {
                            let receiving = &shared.options.receiving;
                            let tops = receiving.tops(shared.mount_root.as_deref());
                            let now = crate::record::now();
                            if let Some((subject, text)) = receiving.make_room(&shares, &tops, now)
                            {
                                let level = crate::notify::Level::Warning;
                                shared.options.notifier.notify(level, subject, text);
                            }
                        }
                        for _ in 0..20 {
                            if shared.finished.load(Ordering::SeqCst) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(500));
                        }
                    }
                });
                s.spawn(move || {
                    // Soon after a device is plugged in, a machine has it.
                    let mut on_cache = false;
                    while !shared.finished.load(Ordering::SeqCst) {
                        // Docker moved to the cache, or away: so did the
                        // new files of its programs' share.
                        if shared.options.docker.is_on_cache() != on_cache {
                            on_cache = !on_cache;
                            if let Err(e) = shared.mark_appdata(on_cache) {
                                eprintln!("paritasd: the share for Docker's projects: {e}");
                            }
                            shared.sync_shares(&mut |_| {});
                        }
                        shared.options.vms.watch_usb();
                        shared.options.vms.return_pci();
                        shared.options.tailscale.keep();
                        if let Some(shares) = shared.user_root() {
                            shared.options.receiving.tidy(&shares, crate::record::now());
                        }
                        for _ in 0..8 {
                            if shared.finished.load(Ordering::SeqCst) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(500));
                        }
                    }
                });
            }
            if !shared.waits_for_passphrase() {
                shared.come_up(&mut events);
            }
            // Each of the others is looked after by threads of its own, also one
            // that is started later.
            let (say, said) = mpsc::channel();
            {
                let shared = &shared;
                s.spawn(move || {
                    while !shared.finished.load(Ordering::SeqCst) {
                        let Ok(one) = hired.recv_timeout(Duration::from_millis(500)) else {
                            continue;
                        };
                        let (say, too) = (say.clone(), Arc::clone(&one));
                        s.spawn(move || {
                            let mut events = |event| drop(say.send(event));
                            apart::look_after_it(shared, &one, &mut events);
                        });
                        s.spawn(move || changing::run(shared, &too));
                    }
                });
            }
            maintain(&shared, &said, &mut events);
            shared.finished.store(true, Ordering::SeqCst);
        });
        ones.extend(shared.beside.into_inner().unwrap());
    }

    let mut arrays = Vec::new();
    for one in ones {
        let one = Arc::into_inner(one)
            .ok_or_else(|| Error::State("the array is still in use by the server".into()))?;
        one.serving.end_all();
        // A check's progress is saved only now and then while it runs.
        one.checks.save_now();
        let array = Arc::clone(&one.array);
        drop(one);
        arrays.push(
            Arc::into_inner(array).ok_or_else(|| {
                Error::State("array still in use after the devices stopped".into())
            })?,
        );
    }
    takeover::forget();
    match failure {
        Some(e) => {
            // Stop cleanly anyway; report why serving failed.
            for array in arrays {
                array.stop()?;
            }
            Err(e)
        }
        None => Ok(arrays),
    }
}

pub use crate::arrays::{Awaited, Find};

impl Find {
    /// The array as it is on the disks at `devices`.
    fn inspect(
        &self,
        devices: &[PathBuf],
    ) -> std::result::Result<crate::array::Inspection, String> {
        let probes = crate::scan::probe_all(devices);
        let array = self.choose(&probes)?;
        crate::array::inspect(probes, array)
            .0
            .map_err(|e| e.to_string())
    }

    /// The array as found on the disks now, while stopped.
    pub fn stopped_status(&self) -> StoppedStatus {
        let mut status = StoppedStatus {
            pid: std::process::id(),
            ..StoppedStatus::default()
        };
        let devices = if self.devices.is_empty() {
            match crate::scan::candidates() {
                Ok(d) => d,
                Err(e) => {
                    status.problem = Some(e.to_string());
                    return status;
                }
            }
        } else {
            self.devices.clone()
        };
        let inspection = match self.inspect(&devices) {
            Ok(i) => i,
            Err(e) => {
                status.problem = Some(e);
                return status;
            }
        };
        let a = &inspection.assembly;
        let sb = &a.superblock;
        status.array_uuid = Some(sb.array_uuid.to_string());
        status.generation = sb.generation;
        status.clean = sb.clean;
        let mut entries = sb.members.clone();
        entries.sort_by_key(|e| e.member);
        status.members = entries
            .iter()
            .map(|e| MemberStatus {
                name: member_name(e.member),
                state: crate::names::state_name(e.state),
                disk: a
                    .present
                    .get(&e.member)
                    .or_else(|| a.stale.get(&e.member))
                    .cloned(),
                bytes: e.data_region_bytes,
                checkpoint: e.state.has_checkpoint().then_some(e.checkpoint),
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
                about: None,
            })
            .collect();
        status.not_found = a.missing.iter().map(|&m| member_name(m)).collect();
        let returning = crate::runtime::returning_members(a);
        status.returning = returning.iter().map(|&m| member_name(m)).collect();
        let health = crate::runtime::health_with_returning(a, &returning);
        status.spare_redundancy = health.spare_redundancy;
        if status.spare_redundancy.is_none() {
            let stale: Vec<String> = a
                .stale
                .keys()
                .filter(|m| matches!(m, paritas_core::recovery::Member::Data(_)))
                .filter(|m| !returning.contains(m))
                .map(|&m| member_name(m))
                .collect();
            status.problem = Some(if stale.is_empty() && !sb.has_parity() {
                let gone: Vec<String> = health
                    .unavailable_data
                    .iter()
                    .map(|&s| member_name(Member::Data(s)))
                    .collect();
                let (is, it) = if gone.len() == 1 {
                    ("is", "it")
                } else {
                    ("are", "them")
                };
                format!(
                    "{} {is} not there, and there is no parity disk to stand in for {it}: put \
                     {it} back, or start without {it} (paritas start --force) to serve the others",
                    capitalise_first(&crate::names::list(&gone)),
                )
            } else if stale.is_empty() {
                "more disks are unavailable than parity can cover: find the missing disks, \
                 or start without them (paritas start --force) to serve the others"
                    .into()
            } else {
                format!(
                    "more disks are unavailable than parity can cover. {} {} back but out of \
                     date: if {} fine, accept {} as {} (`paritas trust`), which loses only \
                     what was written while missing and rebuilds parity",
                    capitalise_first(&crate::names::list(&stale)),
                    if stale.len() == 1 { "is" } else { "are" },
                    if stale.len() == 1 {
                        "it is"
                    } else {
                        "they are"
                    },
                    if stale.len() == 1 { "it" } else { "them" },
                    if stale.len() == 1 {
                        "it is"
                    } else {
                        "they are"
                    },
                )
            });
        }
        status
    }

    /// The array's members found on the disks, with their disks.
    pub fn array_members(&self) -> Vec<(Member, PathBuf)> {
        let devices = if self.devices.is_empty() {
            crate::scan::candidates().unwrap_or_default()
        } else {
            self.devices.clone()
        };
        match self.inspect(&devices) {
            Ok(i) => i.assembly.present.into_iter().collect(),
            Err(_) => Vec::new(),
        }
    }

    /// The disks the array was found on.
    fn array_disks(
        &self,
    ) -> (
        Option<paritas_core::format::superblock::Superblock>,
        Vec<PathBuf>,
    ) {
        let devices = if self.devices.is_empty() {
            crate::scan::candidates().unwrap_or_default()
        } else {
            self.devices.clone()
        };
        match self.inspect(&devices) {
            Ok(i) => {
                let a = i.assembly;
                (
                    Some(a.superblock),
                    a.present
                        .into_values()
                        .chain(a.stale.into_values())
                        .collect(),
                )
            }
            Err(_) => (None, Vec::new()),
        }
    }
}

/// The server while the array is stopped.
/// How long a look at the disks is reused at most, while nothing changes.
const DISK_CACHE_AGE: Duration = Duration::from_secs(5 * 60);

/// What reading the disks found, reused while no disk changed: the web
/// page asks for the state every 2 seconds, and reading every disk that
/// often would keep hard disks from ever spinning down.
struct DiskCache<T> {
    found: Mutex<Option<(DiskKey, Instant, T)>>,
}

/// What changes when a disk is added, removed or written to: the kernel's
/// count of device events (udev makes one when a disk opened for writing is
/// closed) and the list of disks.
#[derive(PartialEq)]
struct DiskKey(u64, Vec<PathBuf>);

impl DiskKey {
    fn now() -> DiskKey {
        let events = std::fs::read_to_string("/sys/kernel/uevent_seqnum")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        DiskKey(events, crate::scan::candidates().unwrap_or_default())
    }
}

impl<T: Clone> DiskCache<T> {
    fn new() -> DiskCache<T> {
        DiskCache {
            found: Mutex::new(None),
        }
    }

    /// The value found last if nothing changed since, or a new one.
    fn get(&self, look: impl FnOnce() -> T) -> T {
        let key = DiskKey::now();
        if let Some((k, at, value)) = &*self.found.lock().unwrap() {
            if *k == key && at.elapsed() < DISK_CACHE_AGE {
                return value.clone();
            }
        }
        let value = look();
        *self.found.lock().unwrap() = Some((key, Instant::now(), value.clone()));
        value
    }

    fn forget(&self) {
        *self.found.lock().unwrap() = None;
    }
}

struct Idle<'a> {
    /// Where the array is looked for: grows with the disks it last used,
    /// when given as a list.
    find: Mutex<Find>,
    /// The array as last found on the disks.
    stopped: DiskCache<StoppedStatus>,
    /// The disks not in the array, as last found.
    disks: DiskCache<std::result::Result<Vec<crate::control::DiskInfo>, String>>,
    options: &'a ServeOptions,
    exit: &'a AtomicBool,
    /// A start asked for, and whether forced (which also allows starting
    /// with more disks lost than parity covers).
    wanted: Mutex<Option<bool>>,
    /// Why the last start failed, or serving ended.
    last_error: Mutex<Option<String>>,
    /// Why the array was held back at boot, until a start.
    held: Mutex<Option<String>>,
    /// Set to end the idle phase.
    finished: AtomicBool,
    /// While the array starts: the state as it was found just before,
    /// answered for the status (the disks are not read meanwhile).
    starting: Mutex<Option<StoppedStatus>>,
}

impl Idle<'_> {
    fn handle(&self, req: Request) -> Response {
        let members = || self.find.lock().unwrap().clone().array_members();
        let req = match crate::sums::answer(&self.options.sums, false, req) {
            Ok(answer) => return answer,
            Err(req) => *req,
        };
        if matches!(
            req,
            Request::Snapshots { .. } | Request::SnapshotsAct { .. }
        ) {
            return Response::Error(ARRAY_STOPPED.into());
        }
        let req = match answer_common(self.options, &members, req) {
            Ok(answer) => return answer,
            Err(req) => *req,
        };
        let mut starting = self.starting.lock().unwrap().clone();
        // With no array to start, the start only waits for one to appear:
        // a change (such as making the array) waits for it to end, as if
        // nothing answered meanwhile, rather than being refused.
        if starting.as_ref().is_some_and(|s| !s.starting)
            && !matches!(req, Request::Status | Request::Stop { exit: true })
        {
            while !self.finished.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(200));
            }
            starting = None;
        }
        if let Some(status) = starting.filter(|_| !req.only_reads() || req == Request::Status) {
            return match req {
                Request::Status => Response::Stopped(status),
                Request::Stop { exit: true } => {
                    self.exit.store(true, Ordering::SeqCst);
                    Response::Done("the server ends once the array has started and stopped".into())
                }
                _ => Response::Error(
                    "the array is starting: try again in a moment, once it has started".into(),
                ),
            };
        }
        if !req.only_reads() {
            // Anything else may change the disks or where they are looked
            // for: look again next time.
            self.stopped.forget();
            self.disks.forget();
        }
        let result = match req {
            Request::Status => {
                let find = self.find.lock().unwrap().clone();
                let mut status = self.stopped.get(|| find.stopped_status());
                status.last_error = self.last_error.lock().unwrap().clone();
                status.held = self.held.lock().unwrap().clone();
                with_health(&mut status, &self.options.health);
                return Response::Stopped(status);
            }
            Request::Start { force } => self.start(force),
            Request::Create {
                parity,
                data,
                erase,
                unprotected,
            } => self.create(parity, data, erase, unprotected),
            Request::AddDisk {
                disk,
                erase,
                parity,
                array,
            } => match array {
                // Which one is meant cannot be told apart here.
                Some(name) if !self.is_first(&name) => Err(format!(
                    "{name} gets a disk while it is in use: start the arrays first"
                )),
                _ => self.add_disk(disk, erase, parity),
            },
            Request::Trust { members } => self.trust(&members),
            Request::Stop { exit: true } => {
                self.exit.store(true, Ordering::SeqCst);
                Ok("the array is stopped; the server is ending".into())
            }
            Request::Stop { exit: false } => Err("the array is already stopped".into()),
            Request::Disks => {
                let find = self.find.lock().unwrap().clone();
                return match self.disks.get(|| {
                    let (sb, mut in_use) = find.array_disks();
                    in_use.extend(configured_cache_disks(&self.options.shares_file));
                    crate::scan::inventory(sb.as_ref(), &in_use)
                        .map(|d| unassigned_health(d, &self.options.limits))
                        .map_err(|e| e.to_string())
                }) {
                    Ok(disks) => Response::Disks(disks),
                    Err(e) => Response::Error(e),
                };
            }
            Request::MountDisk { disk } => {
                let find = self.find.lock().unwrap().clone();
                let (sb, mut in_use) = find.array_disks();
                in_use.extend(configured_cache_disks(&self.options.shares_file));
                let disks = crate::scan::inventory(sb.as_ref(), &in_use).map_err(|e| e.to_string());
                let r = mount_unassigned(self.options, disks, &disk);
                self.disks.forget();
                r
            }
            Request::UnmountDisk { disk } => {
                let r = unmount_unassigned(self.options, &disk);
                self.disks.forget();
                r
            }
            Request::WriteImage {
                place,
                path,
                disk,
                confirm,
            } => {
                let find = self.find.lock().unwrap().clone();
                let (sb, mut in_use) = find.array_disks();
                in_use.extend(configured_cache_disks(&self.options.shares_file));
                let disks = crate::scan::inventory(sb.as_ref(), &in_use).map_err(|e| e.to_string());
                let r = write_image(self.options, disks, &place, &path, &disk, &confirm);
                self.disks.forget();
                r
            }
            Request::Erase {
                disk,
                confirm,
                serial,
            } => self.erase(&disk, &confirm, serial.as_deref()),
            Request::CopyStick {
                disk,
                confirm,
                serial,
            } => self.copy_stick((&disk, &confirm, serial.as_deref())),
            Request::Rescan => crate::hotplug::rescan()
                .map(|n| format!("asked {n} disk controller(s) to look for new disks"))
                .map_err(|e| e.to_string()),
            Request::Detach { disk } => self.detach(&disk),
            Request::MeasureShares { .. }
            | Request::Undelete { .. }
            | Request::UndeleteAct { .. }
            | Request::Doubles { .. }
            | Request::EmptyRecycleBin { .. }
            | Request::RenameShare { .. }
            | Request::CheckFilesystem { .. }
            | Request::PutBackRecycled { .. } => Err(crate::control::ARRAY_STOPPED.into()),
            Request::SpinDownNow { .. } => {
                Err("the array is stopped: start it to spin its disks down".into())
            }
            Request::CheckHealth => {
                let find = self.find.lock().unwrap().clone();
                let members = find.array_members().into_iter();
                let named: Vec<_> = members.map(|(m, p)| (member_name(m), p)).collect();
                read_health(&named, self.options);
                let mut status = find.stopped_status();
                status.last_error = self.last_error.lock().unwrap().clone();
                status.held = self.held.lock().unwrap().clone();
                with_health(&mut status, &self.options.health);
                return Response::Stopped(status);
            }
            Request::Users => {
                return match crate::users::list() {
                    Ok(u) => Response::Users(u),
                    Err(e) => Response::Error(e),
                };
            }
            Request::AddUser { name, password } => {
                crate::users::add(&name, &password).map(|()| format!("user {name} added"))
            }
            Request::SetPassword { name, password } => crate::users::set_password(&name, &password)
                .map(|()| format!("password of {name} changed")),
            Request::RemoveUser { name } => crate::users::remove(&name).and_then(|()| {
                drop_user_from_shares(&self.options.shares_file, &name)?;
                Ok(format!("user {name} removed"))
            }),
            Request::UserShares => {
                return match SharesFile::load(&self.options.shares_file) {
                    Ok(f) => Response::UserShares(f.user_shares),
                    Err(e) => Response::Error(e),
                };
            }
            Request::SetUserShares { share } => {
                // Kept, and applied once the array starts and its shares
                // are mounted.
                (|| {
                    if let Some(name) = &share {
                        crate::shares::check_name(name)?;
                    }
                    let mut file = SharesFile::load(&self.options.shares_file)?;
                    file.user_shares = share.clone();
                    file.save(&self.options.shares_file)?;
                    Ok(match share {
                        Some(name) => format!(
                            "each user will have a share of their own, a folder in share {name}, \
                             once the array is started"
                        ),
                        None => "users have no share of their own".into(),
                    })
                })()
            }
            Request::System => return Response::System(crate::system::info()),
            Request::SetSystem { settings } => crate::system::apply(settings),
            Request::ConfirmNetwork => crate::system::confirm_network(),
            Request::RevertNetwork => crate::system::revert_network(),
            Request::SetRootPassword { password } => {
                crate::system::set_root_password(&password).map(|()| "root's password set".into())
            }
            Request::SetClock { time } => crate::system::set_clock(time),
            Request::Notifications
            | Request::ReadNotifications { .. }
            | Request::ClearNotifications
            | Request::Notify { .. }
            | Request::NotifySettings
            | Request::SetNotifySettings { .. }
            | Request::TestNotify { .. }
            | Request::DiskDetail { .. }
            | Request::SelfTest { .. }
            | Request::AcknowledgeHealth { .. }
            | Request::CheckedSuspect { .. }
            | Request::Docker
            | Request::SetDocker { .. }
            | Request::ComposeFile { .. }
            | Request::ProjectEnv { .. }
            | Request::LookForImages
            | Request::SetRegistry { .. }
            | Request::RemoveRegistry { .. }
            | Request::SaveProject { .. }
            | Request::RemoveProject { .. }
            | Request::ProjectAction { .. }
            | Request::ProjectLogs { .. }
            | Request::OpenConsole { .. }
            | Request::SetSelfTests { .. }
            | Request::Packages
            | Request::InstallPackage { .. }
            | Request::RemovePackage { .. }
            | Request::Tailscale
            | Request::Wifi
            | Request::ActOnWifi { .. }
            | Request::OpenFiles
            | Request::Remotes
            | Request::SaveRemote { .. }
            | Request::ActOnRemote { .. }
            | Request::Allowlist
            | Request::SetAllowlist { .. }
            | Request::Arrays
            | Request::ActOnArray { .. }
            | Request::MirrorReceiving
            | Request::MirrorSending
            | Request::MirrorKey
            | Request::MirrorVersions { .. }
            | Request::Acme
            | Request::SetAcme { .. }
            | Request::ForgetAcme
            | Request::SetTailscale { .. }
            | Request::TailscaleLogin { .. }
            | Request::TailscaleLogout
            | Request::SetMirrorReceiving { .. }
            | Request::InviteMirror { .. }
            | Request::EndMirror { .. }
            | Request::EnterMirrorKey { .. }
            | Request::LetMirrorRemove { .. }
            | Request::SettleMirror { .. }
            | Request::AcceptMirror { .. }
            | Request::ForgetMirror { .. }
            | Request::SaveMirrorCopy { .. }
            | Request::ForgetMirrorCopy { .. }
            | Request::SendMirrorCopy { .. }
            | Request::RestoreMirror { .. }
            | Request::Ups
            | Request::SetUps { .. }
            | Request::History { .. }
            | Request::Usage
            | Request::Checksums
            | Request::ChecksumsAct { .. }
            | Request::Snapshots { .. }
            | Request::SnapshotsAct { .. }
            | Request::Sas
            | Request::TakeSasFiles { .. }
            | Request::RemoveSasFile { .. }
            | Request::UpdateSasCard { .. }
            | Request::Transfers
            | Request::SaveConnection { .. }
            | Request::ForgetConnection { .. }
            | Request::MakeTransferKey
            | Request::IdentifyHost { .. }
            | Request::ListRemote { .. }
            | Request::StartTransfer { .. }
            | Request::SavePlan { .. }
            | Request::ForgetPlan { .. }
            | Request::RunPlan { .. }
            | Request::Vms
            | Request::SetVms { .. }
            | Request::SaveVm { .. }
            | Request::RemoveVm { .. }
            | Request::VmAction { .. }
            | Request::VmImages
            | Request::OpenVmScreen { .. }
            | Request::DockerObjects
            | Request::ContainerDetail { .. }
            | Request::ContainerAction { .. }
            | Request::ContainerLogs { .. }
            | Request::CreateNetwork { .. }
            | Request::RemoveNetwork { .. }
            | Request::CreateVolume { .. }
            | Request::RemoveVolume { .. }
            | Request::DockerImages
            | Request::RemoveImage { .. }
            | Request::PruneImages { .. }
            | Request::OpenContainerConsole { .. }
            | Request::WebPrefs
            | Request::Stick
            | Request::BackupStick
            | Request::RestoreStick { .. }
            | Request::Update
            | Request::UpdateReleases
            | Request::InstallUpdate { .. }
            | Request::RollBackUpdate
            | Request::SetSpinDown { .. }
            | Request::SpinUp
            | Request::SetSpinUp { .. }
            | Request::SetWebPrefs { .. }
            | Request::FileRoots
            | Request::ListFiles { .. }
            | Request::MakeFolder { .. }
            | Request::RenameFile { .. }
            | Request::FilesAs { .. }
            | Request::FileOp { .. }
            | Request::FileJobs
            | Request::CancelFileJob { .. }
            | Request::OpenFile { .. }
            | Request::StartUpload { .. }
            | Request::FinishUpload { .. }
            | Request::AbortUpload { .. }
            | Request::ResumeUpload { .. }
            | Request::UndoFileJob { .. }
            | Request::LocateFile { .. }
            | Request::OpenZip { .. }
            | Request::FetchUrl { .. } => unreachable!("answered by answer_common"),
            Request::ParityCheck {
                action,
                every_days,
                hours,
                ..
            } if action == "schedule" => schedule_checks(&self.options.checks, every_days, hours),
            Request::ParityCheck { .. } => Err("the array is stopped: start it (paritas start) \
                 to check parity while it is served, or end the server (paritas stop --exit) \
                 to check it here"
                .into()),
            Request::Replace { .. }
            | Request::ChangeDisk { .. }
            | Request::CancelChange { .. }
            | Request::Grow { .. }
            | Request::Format { .. }
            | Request::Encryption
            | Request::ActOnEncryption { .. }
            | Request::Shares
            | Request::SaveShare { .. }
            | Request::RemoveShare { .. }
            | Request::SetCache { .. }
            | Request::MirrorCache { .. }
            | Request::RemoveCache { .. }
            | Request::SetCacheSettings { .. }
            | Request::Pools
            | Request::ActOnPool { .. }
            | Request::Mover { .. }
            | Request::Empty { .. }
            | Request::TakeOut { .. } => Err(ARRAY_STOPPED.into()),
        };
        match result {
            Ok(message) => Response::Done(message),
            Err(why) => Response::Error(why),
        }
    }

    /// Creates an array on unassigned disks, erasing those that are not
    /// blank if `erase`, and starts it.
    fn create(
        &self,
        parity: Vec<PathBuf>,
        data: Vec<PathBuf>,
        erase: bool,
        unprotected: bool,
    ) -> std::result::Result<String, String> {
        let find = self.find.lock().unwrap().clone();
        let devices = match find.devices.as_slice() {
            [] => crate::scan::candidates().unwrap_or_default(),
            some => some.to_vec(),
        };
        // Not beside others whose first one is away.
        find.choose(&crate::scan::probe_all(&devices))?;
        if let Some(uuid) = find.stopped_status().array_uuid {
            return Err(format!(
                "an array ({uuid}) is already on the disks: start it, or remove its disks first"
            ));
        }
        if self.wanted.lock().unwrap().is_some() {
            return Err("the array is starting".into());
        }
        if data.is_empty() {
            return Err("choose at least one data disk".into());
        }
        if parity.is_empty() && !unprotected {
            return Err(
                "no parity disk is chosen: without one, a disk that fails takes its \
                        files with it. Choose one, or say that this is agreed to"
                    .into(),
            );
        }
        let alone = parity.is_empty();
        // Any name of a disk (/dev/disk/by-id/…) is its /dev name; making
        // each disk a member wipes the start and end of it, so `erase` is
        // the administrator's consent to that for disks that are not blank.
        let cache = configured_cache_disks(&self.options.shares_file);
        let check = |v: Vec<PathBuf>| -> std::result::Result<Vec<PathBuf>, String> {
            v.iter()
                .map(|p| usable_disk(p, erase, &[], &cache))
                .collect()
        };
        let (parity, data) = (check(parity)?, check(data)?);
        self.stopped.forget();
        self.disks.forget();
        let sb = crate::array::create(&crate::array::CreateSpec {
            parity,
            data: data.clone(),
            region_size: paritas_core::format::DEFAULT_REGION_SIZE,
        })
        .map_err(|e| e.to_string())?;
        let unused: String = crate::array::unused(&sb, &data)
            .iter()
            .map(|(p, whole, used)| format!(". {}", crate::array::unused_words(p, *whole, *used)))
            .collect();
        self.stopped.forget();
        self.disks.forget();
        Ok(match self.start(false) {
            Ok(_) if alone => format!(
                "array {} created and starting; nothing protects it until a parity disk is added",
                sb.array_uuid
            ),
            Ok(_) => format!(
                "array {} created and starting; parity is computed in the background, \
                 and the array is unprotected until it is done{unused}",
                sb.array_uuid
            ),
            Err(e) => format!(
                "array {} created, but it did not start: {e}{unused}",
                sb.array_uuid
            ),
        })
    }

    /// Accepts stale data disks as they are, then starts the array, which
    /// rebuilds parity.
    fn trust(&self, members: &[String]) -> std::result::Result<String, String> {
        if self.wanted.lock().unwrap().is_some() {
            return Err("the array is starting".into());
        }
        let members = members
            .iter()
            .map(|m| crate::names::parse_member(m))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let find = self.find.lock().unwrap().clone();
        let devices = if find.devices.is_empty() {
            crate::scan::candidates().map_err(|e| e.to_string())?
        } else {
            find.devices.clone()
        };
        self.stopped.forget();
        self.disks.forget();
        let probes = crate::scan::probe_all(&devices);
        let array = find.choose(&probes)?;
        crate::array::trust(probes, array, &members).map_err(|e| e.to_string())?;
        self.stopped.forget();
        self.disks.forget();
        let names: Vec<String> = members.iter().map(|&m| member_name(m)).collect();
        let as_is = if names.len() == 1 {
            "it is"
        } else {
            "they are"
        };
        let names = crate::names::list(&names);
        Ok(match self.start(false) {
            Ok(_) => format!(
                "{names} accepted as {as_is}; the array is starting, and parity is rebuilt \
                 in the background (the array is unprotected until it is done)"
            ),
            Err(e) => format!("{names} accepted as {as_is}, but the array did not start: {e}"),
        })
    }

    /// Whether `name` is that of the first array, or its UUID.
    fn is_first(&self, name: &str) -> bool {
        let find = self.find.lock().unwrap().clone();
        let Some(uuid) = find.stopped_status().array_uuid else {
            return false;
        };
        let file = crate::arrays::file_beside(&self.options.shares_file);
        let known = crate::arrays::ArraysFile::load(&file).unwrap_or_default();
        let called = known.arrays.iter().find(|a| a.uuid == uuid);
        uuid == name
            || called
                .map_or("Main", |a| &a.name)
                .eq_ignore_ascii_case(name)
    }

    /// Adds a disk to the stopped array as a new data or parity disk, then
    /// starts it.
    fn add_disk(
        &self,
        disk: PathBuf,
        erase: bool,
        parity: bool,
    ) -> std::result::Result<String, String> {
        let find = self.find.lock().unwrap().clone();
        let status = find.stopped_status();
        if status.array_uuid.is_none() {
            return Err("there is no array yet: create one".into());
        }
        if let Some(problem) = status.problem {
            return Err(format!("the array cannot be started: {problem}"));
        }
        if !status.not_found.is_empty() {
            return Err(format!(
                "{} not found: put the array's disks back, or replace them, before adding one",
                crate::names::list(&status.not_found)
            ));
        }
        if self.wanted.lock().unwrap().is_some() {
            return Err("the array is starting".into());
        }
        let (array_uuid, members) = find.array_disks();
        let ours: Vec<PathBuf> = members
            .iter()
            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
            .collect();
        let cache = configured_cache_disks(&self.options.shares_file);
        let disk = usable_disk(&disk, erase, &[], &cache)?;
        if ours.contains(&disk) {
            return Err(format!("{} is already in the array", disk.display()));
        }
        let own = array_uuid.as_ref().map(|s| s.array_uuid);
        let taken = crate::arrays::taken_now(&self.options.shares_file, own, &[])?;
        // By what was read already: the array is not started for a disk
        // that cannot be added.
        if let Some(sb) = &array_uuid {
            crate::runtime::can_add(sb, &members, &disk, parity, &taken)
                .map_err(|e| e.to_string())?;
        }
        self.stopped.forget();
        self.disks.forget();
        let options = crate::runtime::StartOptions {
            array: array_uuid.map(|s| s.array_uuid).or(find.array),
            ..Default::default()
        };
        let (array, report) = Array::start(crate::scan::probe_all(&members), &options)
            .map_err(|e| format!("cannot open the array: {e}"))?;
        // Not done here, but not forgotten either: stopped, it stays unclean.
        array.plan_resync(!report.was_clean, report.bitmap_lost);
        for (level, subject, body) in crate::catch_up::growth(&report) {
            self.options.notifier.notify(level, subject, body);
        }
        let added = BlockDevice::open(&disk, true)
            .map_err(|e| e.to_string())
            .and_then(|dev| {
                if parity {
                    array.add_parity_disk(dev)
                } else {
                    array.add_data_disk_beside(dev, &taken)
                }
                .map_err(|e| e.to_string())
            });
        array
            .stop()
            .map_err(|e| format!("stopping the array: {e}"))?;
        self.stopped.forget();
        self.disks.forget();
        let added = added?;
        // A server given its disks by name looks for the new one too.
        {
            let mut find = self.find.lock().unwrap();
            if !find.devices.is_empty() && !find.devices.contains(&disk) {
                find.devices.push(disk.clone());
            }
        }
        Ok(added.words(&disk, self.start(false).err()))
    }

    fn start(&self, force: bool) -> std::result::Result<String, String> {
        let find = self.find.lock().unwrap().clone();
        let status = find.stopped_status();
        let lost = status.array_uuid.is_some() && status.spare_redundancy.is_none();
        if let Some(problem) = status.problem {
            if !(lost && force) {
                let consequence = "the other disks are served, and the lost ones' files \
                                   cannot be read until they are back";
                return Err(if !lost {
                    format!("cannot start: {problem}")
                } else if problem.contains("paritas start --force") {
                    format!("cannot start: {problem}. Started so, {consequence}")
                } else {
                    format!(
                        "cannot start: {problem}; or start anyway (paritas start --force): {consequence}"
                    )
                });
            }
        }
        if !status.not_found.is_empty() && !force {
            return Err(not_found_refusal(&status.not_found));
        }
        let mut wanted = self.wanted.lock().unwrap();
        if wanted.is_some() {
            return Err("the array is already starting".into());
        }
        *self.last_error.lock().unwrap() = None;
        *self.held.lock().unwrap() = None;
        *wanted = Some(force);
        Ok("starting the array".into())
    }

    fn detach(&self, disk: &Path) -> std::result::Result<String, String> {
        let real = std::fs::canonicalize(disk).map_err(|e| format!("{}: {e}", disk.display()))?;
        let find = self.find.lock().unwrap().clone();
        let (_, members) = find.array_disks();
        // The array is stopped, so pulling one of its disks is safe: it is
        // missing at the next start, until it is put back or replaced.
        let member = members
            .iter()
            .any(|p| std::fs::canonicalize(p).is_ok_and(|p| p == real));
        let mut message = crate::hotplug::spin_down_and_detach(disk).map_err(|e| e.to_string())?;
        if member {
            self.stopped.forget();
            self.disks.forget();
            message += ". It is a disk of the array, which counts it as missing until it is \
                        put back or replaced (paritas replace)";
        }
        eprintln!("paritasd: {message}");
        Ok(message)
    }
}

/// Why a start is refused while members are not found, and what starting
/// anyway does: a missing data disk is emulated from parity, while a
/// missing parity disk leaves the array with less protection.
fn not_found_refusal(not_found: &[String]) -> String {
    let them = if not_found.len() == 1 { "it" } else { "them" };
    let (parity, data): (Vec<String>, Vec<String>) = not_found
        .iter()
        .cloned()
        .partition(|n| n.starts_with("parity"));
    let mut effects = Vec::new();
    if !data.is_empty() {
        effects.push(format!(
            "the files on {} are served from parity until rebuilt",
            crate::names::list(&data)
        ));
    }
    if !parity.is_empty() {
        effects.push(if parity.len() == 1 {
            "the array has one parity disk fewer until it is back or replaced".to_string()
        } else {
            format!(
                "the array has {} parity disks fewer until they are back or replaced",
                parity.len()
            )
        });
    }
    format!(
        "{} not found: starting marks {them} missing, and {}. Put {them} back, or start anyway \
         (paritas start --force)",
        crate::names::list(not_found),
        effects.join("; ")
    )
}

/// Fills in the last health reading of each member.
fn with_health(status: &mut StoppedStatus, cache: &HealthCache) {
    let health = cache.lock().unwrap().clone();
    for m in &mut status.members {
        m.health = health.get(&m.name).cloned();
        m.about = m.disk.as_deref().map(crate::control::DiskAbout::of);
    }
}

/// Takes user `name` off every share's lists in `shares_file`.
fn drop_user_from_shares(shares_file: &Path, name: &str) -> std::result::Result<bool, String> {
    let mut file = SharesFile::load(shares_file)?;
    let mut changed = false;
    for share in &mut file.shares {
        for list in [&mut share.smb.read, &mut share.smb.write] {
            let before = list.len();
            list.retain(|u| u != name);
            changed |= list.len() != before;
        }
    }
    if changed {
        file.save(shares_file)?;
    }
    Ok(changed)
}

/// Why a start did not happen.
#[derive(Debug)]
pub enum StartFailure {
    /// It failed.
    Error(String),
    /// It was held back on purpose, with why: at boot, a disk in use at
    /// the last stop was not found (`--if-disks-missing hold`). A person
    /// starts it, with or without the disk.
    Held(String),
}

impl From<String> for StartFailure {
    fn from(e: String) -> StartFailure {
        StartFailure::Error(e)
    }
}

/// Runs the server: answers on the control socket until `exit` is set,
/// starting the array at once if `autostart`, and again whenever asked
/// after a stop. `start` starts the array found on the disks given (every
/// disk if none), `true` at the first start, which may wait for disks;
/// `stopped` stops it cleanly once served.
#[allow(clippy::too_many_arguments)]
pub fn daemon(
    find: &Find,
    options: &ServeOptions,
    exit: &AtomicBool,
    autostart: bool,
    mut start: impl FnMut(bool, bool, &[PathBuf]) -> std::result::Result<Array, StartFailure>,
    mut stopped: impl FnMut(Array) -> std::result::Result<(), String>,
    mut events: impl FnMut(Event),
) -> Result<()> {
    let server = options.socket.as_deref().map(Server::bind).transpose()?;
    // The socket is bound, so no other server runs.
    takeover::end_helpers();
    private_mounts()?;
    // An earlier server that died without stopping leaves its mounts
    // behind: in the copy this namespace started with (where they pin its
    // devices, so new ones cannot be made), and in the system's (where they
    // block mounting again). The socket is bound, so no other server runs.
    crate::fs::detach_copied_mounts();
    // Its devices, if they wait to be taken over, are not dead; and to look at
    // a share on them would wait as well.
    if !takeover::left() {
        takeover::detach_dead();
    }
    #[cfg(target_os = "linux")]
    {
        let (sb, mut in_use) = find.array_disks();
        in_use.extend(configured_cache_disks(&options.shares_file));
        if let Ok(disks) = crate::scan::inventory(sb.as_ref(), &in_use) {
            mount_again(options, &disks);
        }
        file_housekeeping(options);
        settle_settings(options);
        watch_network(options);
        renew_certificate(options);
    }
    let idle = Idle {
        find: Mutex::new(find.clone()),
        stopped: DiskCache::new(),
        disks: DiskCache::new(),
        options,
        exit,
        // The start at launch never starts with lost disks: only a person
        // asking for it (paritas start --force) does.
        wanted: Mutex::new(autostart.then_some(false)),
        last_error: Mutex::new(None),
        held: Mutex::new(None),
        finished: AtomicBool::new(false),
        starting: Mutex::new(None),
    };
    let mut first = true;
    loop {
        // Wait, answering requests, until a start is asked for.
        let wanted = idle.wanted.lock().unwrap().is_some();
        if !wanted {
            // Nobody takes them over while it waits.
            takeover::give_up();
            events(Event::Waiting);
            idle.finished.store(false, Ordering::SeqCst);
            thread::scope(|s| {
                if let Some(server) = &server {
                    s.spawn(|| server.run(&idle.finished, |req| idle.handle(req)));
                }
                while !exit.load(Ordering::SeqCst) && idle.wanted.lock().unwrap().is_none() {
                    thread::sleep(Duration::from_millis(100));
                }
                idle.finished.store(true, Ordering::SeqCst);
            });
        }
        if exit.load(Ordering::SeqCst) {
            takeover::give_up();
            return Ok(());
        }
        let devices = idle.find.lock().unwrap().devices.clone();
        let notifier = &options.notifier;
        let mut started = false;
        let force = idle.wanted.lock().unwrap().unwrap_or(false);
        let mut held = None;
        // Requests are answered while it starts: the status says so, and
        // anything else that needs the disks waits for the start to end.
        let before = {
            let find = idle.find.lock().unwrap().clone();
            let mut status = idle.stopped.get(|| find.stopped_status());
            // With no array on the disks there is nothing to start: the
            // start ends at once (or waits for disks that may never come).
            status.starting = status.array_uuid.is_some();
            status
        };
        *idle.starting.lock().unwrap() = Some(before);
        idle.finished.store(false, Ordering::SeqCst);
        let result = thread::scope(|s| {
            if let Some(server) = &server {
                s.spawn(|| server.run(&idle.finished, |req| idle.handle(req)));
            }
            let result = start(first, force, &devices);
            idle.finished.store(true, Ordering::SeqCst);
            result
        });
        // Asked to end meanwhile: not starting is no failure to tell of.
        if result.is_err() && exit.load(Ordering::SeqCst) {
            takeover::give_up();
            return Ok(());
        }
        *idle.starting.lock().unwrap() = None;
        idle.stopped.forget();
        idle.disks.forget();
        let outcome = match result {
            Err(StartFailure::Held(why)) => {
                held = Some(why);
                Ok(None)
            }
            Err(StartFailure::Error(e)) => Err(e),
            Ok(array) => Ok(Some(array)),
        }
        .and_then(|array| {
            let Some(array) = array else {
                return Ok(());
            };
            started = true;
            notifier.notify(crate::notify::Level::Info, "The array started", "");
            let beside = {
                let devices = idle.find.lock().unwrap().devices.clone();
                whose::start_others(&array, &devices, options)
            };
            let mut served = serve(array, beside, options, server.as_ref(), exit, &mut events)
                .map_err(|e| e.to_string())?;
            let others = served.split_off(1);
            let served = served.remove(0);
            for other in others {
                stopped(other)?;
            }
            // A disk given by name that the array stopped using stays
            // listed; one it started using (a replacement) is added.
            let mut find = idle.find.lock().unwrap();
            if !find.devices.is_empty() {
                for (_, path) in served.devices() {
                    if !find.devices.contains(&path) {
                        find.devices.push(path);
                    }
                }
            }
            drop(find);
            stopped(served)?;
            notifier.notify(crate::notify::Level::Info, "The array stopped", "");
            Ok(())
        });
        first = false;
        *idle.wanted.lock().unwrap() = None;
        if let Some(why) = held {
            notifier.notify(
                crate::notify::Level::Alert,
                "The array was not started",
                why.clone(),
            );
            events(Event::Error(why.clone()));
            *idle.held.lock().unwrap() = Some(why);
        }
        if let Err(e) = &outcome {
            notifier.notify(
                crate::notify::Level::Alert,
                if started {
                    "The array stopped with an error"
                } else {
                    "The array could not start"
                },
                e.clone(),
            );
        }
        if let Err(e) = outcome {
            events(Event::Error(e.clone()));
            *idle.last_error.lock().unwrap() = Some(e);
        }
        if exit.load(Ordering::SeqCst) {
            return Ok(());
        }
    }
}

/// Backs up the stick's settings to every data disk mounted (see
/// [`crate::stick::back_up`]). Returns the backups made (none where
/// nothing changed); an error if any disk could not take one.
fn back_up_stick(options: &ServeOptions) -> std::result::Result<Vec<crate::stick::Backup>, String> {
    if !Path::new(crate::system::RELEASE).exists() {
        return Err("this system did not start from a Paritas USB stick".into());
    }
    let root = options
        .mount_root
        .as_deref()
        .ok_or("the data disks are not mounted by Paritas (--no-mount)")?;
    use crate::stick::in_system;
    let mounts = std::fs::read_to_string(crate::stick::SYSTEM_MOUNTS).map_err(|e| e.to_string())?;
    let dirs = crate::stick::backup_dirs(&mounts, root);
    if dirs.is_empty() {
        return Err(
            "no data disk is mounted to keep the backup on: start the array, and format a disk"
                .into(),
        );
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // Read and written as the system sees them (see `SYSTEM_MOUNTS`).
    let settings = crate::stick::archive(&in_system(Path::new(crate::system::STICK)), "config")
        .map_err(|e| format!("reading the stick's settings: {e}"))?;
    let mut made = Vec::new();
    let mut failed = Vec::new();
    for dir in dirs {
        match crate::stick::keep(&settings, &in_system(&dir), now) {
            Ok(Some(b)) => made.push(crate::stick::Backup {
                path: dir.join(b.path.file_name().unwrap_or_default()),
                ..b
            }),
            Ok(None) => {}
            Err(e) => failed.push(format!("{}: {e}", dir.display())),
        }
    }
    if !failed.is_empty() {
        return Err(format!(
            "backing up the stick's settings{}: {}",
            if made.is_empty() {
                String::new()
            } else {
                format!(" (made on {} other disk(s))", made.len())
            },
            failed.join("; ")
        ));
    }
    Ok(made)
}

/// The stick as the system sees it (see [`crate::stick::SYSTEM_MOUNTS`]).
#[cfg(target_os = "linux")]
fn stick_root() -> PathBuf {
    crate::stick::in_system(Path::new(crate::update::STICK_ROOT))
}

#[cfg(target_os = "linux")]
fn update_status(options: &ServeOptions) -> Response {
    let mut status = crate::update::status(&stick_root(), &options.updater);
    let development = options.prefs.get().development_releases;
    // Not once it is there to start.
    status.newer = options
        .announcer
        .newer(&status.running, development)
        .filter(|n| status.installed.as_ref() != Some(n));
    Response::Update(status)
}

/// On a recovery drive that has not restored its settings: looks for their
/// backups on the array's data disks before the array is started, so that
/// one held back for a missing disk does not keep them from it. The disks
/// are mounted for reading only, nothing on them replayed or written.
/// Restores the newest and has the system restart; says whether it does.
#[cfg(target_os = "linux")]
pub fn recover_before_start(find: &Find) -> bool {
    use crate::fs::Contents;
    use crate::stick::{RECOVER, Recovery, in_system};
    use std::ffi::OsStr;
    let config = in_system(Path::new(crate::system::STICK));
    if !Path::new(crate::system::RELEASE).exists() || !config.join(RECOVER).is_file() {
        return false;
    }
    let run = |program: &str, args: &[&OsStr]| crate::fs::host_run(program, args);
    let mut mounted = Vec::new();
    for (member, disk) in find.array_members() {
        let Member::Data(slot) = member else {
            continue;
        };
        // The data region: a member's second partition.
        let Some(part) = crate::cache::partition(&disk, 2) else {
            continue;
        };
        let Ok(Contents::Filesystem(kind)) = crate::fs::probe_filesystems(&part) else {
            continue;
        };
        let options = match kind.as_str() {
            "xfs" => "ro,norecovery,nouuid",
            "ext4" => "ro,noload",
            "btrfs" => "ro,rescue=nologreplay",
            _ => continue,
        };
        let at = PathBuf::from(format!("/run/paritas/recover/{slot}"));
        let made = run("mkdir", &["-p".as_ref(), at.as_os_str()]).and_then(|()| {
            run(
                "mount",
                &[
                    "-t".as_ref(),
                    kind.as_ref(),
                    "-o".as_ref(),
                    options.as_ref(),
                    part.as_os_str(),
                    at.as_os_str(),
                ],
            )
        });
        match made {
            Ok(()) => mounted.push(at),
            Err(e) => eprintln!("paritasd: looking for backups on {}: {e}", part.display()),
        }
    }
    let dirs: Vec<PathBuf> = mounted
        .iter()
        .map(|at| in_system(&at.join(crate::stick::BACKUP_DIR)))
        .collect();
    let mut restored = false;
    if !crate::stick::backups_in(&dirs).is_empty() {
        match crate::stick::recover(&config, &dirs) {
            Recovery::Restored(from) => {
                eprintln!(
                    "paritasd: recovery drive: settings restored from {}, restarting to use them",
                    from.display()
                );
                restored = true;
            }
            Recovery::Failed(why) => {
                // Tried again once the array has started.
                eprintln!("paritasd: recovery drive: {why}");
                let _ = std::fs::write(config.join(RECOVER), "");
            }
            Recovery::None => {}
        }
    }
    for at in &mounted {
        if let Err(e) = run("umount", &[at.as_os_str()]) {
            eprintln!("paritasd: {}: {e}", at.display());
        }
    }
    restored
        && match run("systemctl", &["--no-block".as_ref(), "reboot".as_ref()]) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("paritasd: restart the system to use the settings: {e}");
                false
            }
        }
}

/// Looks for a new release now and then, for as long as the server runs,
/// and tells of one once.
#[cfg(target_os = "linux")]
pub fn announce_releases(options: &ServeOptions) {
    use crate::update;
    if !Path::new(crate::system::RELEASE).exists() {
        return;
    }
    let (url, prefs) = (options.releases_url.clone(), options.prefs.clone());
    let (announcer, updater) = (options.announcer.clone(), options.updater.clone());
    let notifier = options.notifier.clone();
    // Some time after the start, and not every server at the same time. A
    // list served elsewhere is a test's, which does not wait.
    let mut random = [0u8; 2];
    let _ = getrandom::fill(&mut random);
    let first = if url == update::RELEASES_URL {
        600 + u64::from(u16::from_le_bytes(random)) % 1800
    } else {
        5
    };
    let _ = thread::Builder::new()
        .name("paritas-releases".into())
        .spawn(move || {
            thread::sleep(Duration::from_secs(first));
            loop {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let wanted = prefs.get();
                if wanted.announce_releases && announcer.due(now) {
                    match update::releases(&url) {
                        Ok(list) => announcer.read(&list, now),
                        Err(e) => {
                            eprintln!("paritasd: looking for a new release: {e}");
                            announcer.failed(now);
                        }
                    }
                }
                if wanted.announce_releases {
                    let status = update::status(&stick_root(), &updater);
                    if let Some(version) = announcer.to_tell(
                        &status.running,
                        status.installed.as_deref(),
                        wanted.development_releases,
                    ) {
                        notifier.notify(
                            crate::notify::Level::Info,
                            format!("Paritas {version} is available"),
                            format!(
                                "This server runs {}. See what is new and install it on the web \
                                 page, under Settings › Update, or with paritas system update.",
                                status.running
                            ),
                        );
                    }
                }
                thread::sleep(Duration::from_secs(60));
            }
        });
}

#[cfg(not(target_os = "linux"))]
pub fn announce_releases(_: &ServeOptions) {}

#[cfg(target_os = "linux")]
fn releases(options: &ServeOptions) -> Response {
    match crate::update::releases(&options.releases_url) {
        Ok(r) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            options.announcer.read(&r, now);
            Response::Releases(r)
        }
        Err(e) => Response::Error(e),
    }
}

/// Starts installing a release in the background (see
/// [`crate::update::install`]): `version` downloaded from the release
/// list, or the zip `file`.
#[cfg(target_os = "linux")]
fn install_update(
    options: &ServeOptions,
    version: Option<String>,
    file: Option<PathBuf>,
    allow_unsigned: bool,
) -> std::result::Result<String, String> {
    use crate::update;
    let root = stick_root();
    if let Some(why) = update::unsupported(&root, &update::cmdline()) {
        return Err(why);
    }
    let (what, url) = match (&version, &file) {
        (Some(v), None) => {
            let list = update::releases(&options.releases_url)?;
            let r = list
                .into_iter()
                .find(|r| r.version == v.trim_start_matches('v'))
                .ok_or_else(|| format!("no release {v} is published"))?;
            let url = r
                .zip_url
                .ok_or_else(|| format!("release {} has no paritas-{}.zip", r.version, r.version))?;
            (r.version, Some(url))
        }
        (None, Some(f)) => {
            if !f.is_absolute() {
                return Err(format!("{}: give the file's full path", f.display()));
            }
            let name = f
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            (name, None)
        }
        _ => return Err("give a version or a file".into()),
    };
    if allow_unsigned && file.is_none() {
        return Err("only a file can be installed unsigned, never a download".into());
    }
    options.updater.begin(&what)?;
    let updater = options.updater.clone();
    let notifier = options.notifier.clone();
    let spawned = thread::Builder::new()
        .name("paritas-update".into())
        .spawn(move || {
            let download =
                crate::stick::in_system(&Path::new(update::DOWNLOADS).join("update.zip"));
            let zip = match (&url, &file) {
                (Some(url), _) => {
                    let got = update::download(url, &download, &|done, total| {
                        updater.progress("downloading", done, total);
                    });
                    got.map(|()| download.clone())
                }
                (None, Some(f)) => Ok(crate::stick::in_system(f)),
                (None, None) => Err("nothing to install".to_string()),
            };
            let result = zip.and_then(|zip| {
                update::install(
                    &zip,
                    &root,
                    &update::trusted_keys(),
                    allow_unsigned,
                    &|phase, done, total| updater.progress(phase, done, total),
                )
            });
            let _ = std::fs::remove_file(&download);
            // An upload from the web page is the server's to remove.
            if let Some(f) = file.as_ref().filter(|f| f.starts_with(update::UPLOADS)) {
                let _ = std::fs::remove_file(crate::stick::in_system(f));
            }
            let outcome = result.map(|i| {
                let mut m = format!(
                    "Paritas {} is on the stick: it starts at the next restart",
                    i.version
                );
                if i.unsigned {
                    m += " (unsigned: a modified system, not the project's)";
                }
                if let Some(p) = &i.previous {
                    m += &format!("; {p} is kept to start instead if it fails");
                }
                if let Some(r) = &i.removed_previous {
                    m += &format!(" ({r}, kept before, was removed to make room)");
                }
                let gone = crate::packages::left_out(
                    &root.join(update::SYSTEM),
                    &crate::shares::host_path(Path::new(crate::packages::DEFAULT_CONFIG)),
                );
                if !gone.is_empty() {
                    m += &format!(
                        ". It does not have these packages installed here, which work again \
                         only with a version that does: {}",
                        gone.join(", ")
                    );
                }
                if !i.boot_files.is_empty() {
                    // Both versions start through it: say so, and how back.
                    m += &format!(
                        ". Its boot loader came with changes, and was updated too ({}): should \
                         the stick no longer start at all, write this release onto it again with \
                         paritas-usb, which keeps its settings",
                        i.boot_files
                            .iter()
                            .map(|f| f.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                m
            });
            match &outcome {
                Ok(m) => {
                    notifier.notify(crate::notify::Level::Info, "An update is ready", m.clone())
                }
                Err(e) => notifier.notify(
                    crate::notify::Level::Warning,
                    "An update failed",
                    format!("{e}. The system on the stick was not changed."),
                ),
            }
            updater.end(&outcome);
        });
    if let Err(e) = spawned {
        let e = format!("cannot start the update: {e}");
        options.updater.end(&Err(e.clone()));
        return Err(e);
    }
    Ok(format!(
        "installing {what} in the background: `paritas system update` shows how it goes"
    ))
}

#[cfg(target_os = "linux")]
fn roll_back_update() -> Response {
    match crate::update::roll_back(&stick_root()) {
        Ok(v) => Response::Done(format!(
            "{v} is the version that starts now: restart the system to use it"
        )),
        Err(e) => Response::Error(e),
    }
}

#[cfg(not(target_os = "linux"))]
fn update_status(options: &ServeOptions) -> Response {
    Response::Update(crate::update::UpdateStatus {
        unsupported: Some("updates are made on Paritas OS only".into()),
        job: options.updater.job(),
        ..Default::default()
    })
}

#[cfg(not(target_os = "linux"))]
fn releases(_: &ServeOptions) -> Response {
    Response::Error("updates are made on Paritas OS only".into())
}

#[cfg(not(target_os = "linux"))]
fn install_update(
    _: &ServeOptions,
    _: Option<String>,
    _: Option<PathBuf>,
    _: bool,
) -> std::result::Result<String, String> {
    Err("updates are made on Paritas OS only".into())
}

#[cfg(not(target_os = "linux"))]
fn roll_back_update() -> Response {
    Response::Error("updates are made on Paritas OS only".into())
}

/// The largest backup restored: the stick's settings are small.
const MAX_BACKUP: u64 = 64 << 20;

/// Puts a backup's settings on the stick (see [`crate::stick::restore`]).
/// `path` is as the system sees it.
fn restore_stick(
    path: &Path,
    parts: &[crate::stick::Part],
) -> std::result::Result<crate::stick::Restored, String> {
    use crate::stick::in_system;
    if !Path::new(crate::system::RELEASE).exists() {
        return Err("this system did not start from a Paritas USB stick".into());
    }
    if !path.is_absolute() {
        return Err(format!("{}: give the backup's full path", path.display()));
    }
    let seen = in_system(path);
    let too_big = std::fs::metadata(&seen)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len()
        > MAX_BACKUP;
    if too_big {
        return Err(format!(
            "{}: too large to be a backup of the stick's settings",
            path.display()
        ));
    }
    let data = std::fs::read(&seen).map_err(|e| format!("{}: {e}", path.display()))?;
    crate::stick::restore_parts(&data, &in_system(Path::new(crate::system::STICK)), parts)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// How often the stick's settings are backed up (when they changed), and
/// how long after a start the first backup waits.
const STICK_BACKUP_EVERY: Duration = Duration::from_secs(24 * 3600);
const STICK_BACKUP_FIRST: Duration = Duration::from_secs(10 * 60);

/// How often the array's state is compared, for notifications.
const WATCH_INTERVAL: Duration = Duration::from_secs(10);

/// Compares the array's state every [`WATCH_INTERVAL`] while it is served,
/// telling what changed (see [`crate::notify::changes`]).
fn watch(shared: &Shared<'_>) {
    use crate::notify::{Snapshot, changes, settle_usage};
    let notifier = &shared.options.notifier;
    // Compared first with the stick as it should be, so that one already
    // read-only, gone or nearly full is told at once.
    let mut stick = crate::stick::status(None).as_if_well();
    let started = Instant::now();
    let mut backed_up: Option<Instant> = None;
    let mut backup_failed = false;
    // What an earlier server told of this array is not told again: a
    // restart while it is unprotected does not say so once more.
    let array_uuid = shared.status().array_uuid;
    let mut last: Option<Snapshot> = notifier.last_told(&array_uuid);
    notifier.resume();
    let mut lasts: BTreeMap<String, Snapshot> = BTreeMap::new();
    while !shared.finished.load(Ordering::SeqCst) {
        let settings = notifier.settings().unwrap_or_default();
        let status = shared.status();
        let mut snap = Snapshot::of(&status);
        snap.keeps_deleted = shared.has_snapshots();
        settle_usage(last.as_ref(), &mut snap, &settings);
        for (level, subject, body) in changes(last.as_ref(), &snap, &settings) {
            notifier.notify(level, subject, body);
        }
        notifier.told(&status.array_uuid, &snap, &settings);
        last = Some(snap);
        for other in &status.beside {
            let uuid = &other.array_uuid;
            let snap = Snapshot::of(other);
            let last = lasts
                .insert(uuid.clone(), snap.clone())
                .or_else(|| notifier.last_told(uuid));
            notifier.told(uuid, &snap, &settings);
            for (level, subject, body) in changes(last.as_ref(), &snap, &settings) {
                let name = other.name.as_deref().unwrap_or_default();
                notifier.notify(level, format!("{name}: {subject}"), body);
            }
        }
        let now = crate::stick::status(None);
        for (level, subject, body) in crate::stick::changes(&stick, &now) {
            notifier.notify(level, subject, body);
        }
        stick = now;
        let slots = shared.data_slots();
        let away = |name: &str| {
            let of = |s: &&SlotInfo| member_name(Member::Data(s.slot)) == name;
            slots.iter().find(of).is_some_and(|s| !s.present)
        };
        let mut disks = shared.named();
        disks.retain(|(name, _)| !away(name));
        shared.test_when_due(&status, &disks);
        // A disk testing itself looks idle, and spinning it down would end
        // its test.
        let testing = shared.options.self_tests.lock().unwrap().clone();
        let disks: Vec<(String, PathBuf)> = disks
            .into_iter()
            .filter(|(_, p)| !testing.contains(p))
            .collect();
        let gate = crate::spinup::gate();
        if gate.info().settings != crate::spinup::SpinUpSettings::default() {
            let spin_down = &shared.options.spin_down;
            let sleep = |name: &str| spin_down.state(name).down_since.is_some();
            let known = shared.named().into_iter();
            let known: Vec<(PathBuf, bool)> = known.map(|(m, p)| (p, sleep(&m))).collect();
            let measured = shared.options.ups.watts();
            gate.know(&known, measured);
            if let Some((subject, body)) = shared.options.spin_up.tell(&gate.info()) {
                notifier.notify(crate::notify::Level::Warning, subject, body);
            }
        }
        let counted = shared.array_disks().into_iter();
        let history = &shared.options.history;
        let pools = shared.pool_disks().into_iter().map(|(_, d)| d);
        history.count_disks(counted.chain(shared.cache_disks()).chain(pools));
        for event in shared.options.spin_down.look(&disks) {
            match event {
                crate::spindown::Event::SpunDown(name) => {
                    eprintln!("paritasd: {name} spun down, idle")
                }
                crate::spindown::Event::Refused(name, why) => {
                    eprintln!("paritasd: {name} cannot be spun down: {why}");
                    notifier.notify(
                        crate::notify::Level::Info,
                        format!("{} cannot be spun down", capitalise_first(&name)),
                        format!("{why}. It stays spinning; the other disks still spin down."),
                    );
                }
            }
        }
        let due = match backed_up {
            None => started.elapsed() >= STICK_BACKUP_FIRST,
            Some(at) => at.elapsed() >= STICK_BACKUP_EVERY,
        };
        if stick.present && due {
            backed_up = Some(Instant::now());
            match back_up_stick(shared.options) {
                Ok(_) => backup_failed = false,
                Err(e) => {
                    eprintln!("paritasd: {e}");
                    if !backup_failed {
                        notifier.notify(
                            crate::notify::Level::Warning,
                            "The USB stick's settings could not be backed up",
                            e,
                        );
                    }
                    backup_failed = true;
                }
            }
        }
        let since = Instant::now();
        while since.elapsed() < WATCH_INTERVAL && !shared.finished.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(500));
        }
    }
    shared.options.history.count_disks([]);
}

/// Sets how often parity checks are run, and at what hours: what is not given
/// stays as it is.
fn schedule_checks(
    checks: &crate::check::Checks,
    every_days: Option<u32>,
    hours: Option<String>,
) -> std::result::Result<String, String> {
    if every_days.is_none() && hours.is_none() {
        return Err("say how many days apart (0 for never), or at what hours".into());
    }
    // Read before anything is changed.
    let hours = match hours.as_deref() {
        None => None,
        Some("any") => Some(None),
        Some(text) => Some(Some(crate::quiet::Quiet::parse(text)?)),
    };
    if let Some(hours) = hours {
        checks.set_hours(hours);
    }
    if let Some(days) = every_days {
        checks.set_every(days);
    }
    let book = checks.book();
    Ok(match (book.every_days, book.hours) {
        (0, _) if every_days.is_none() => {
            "no parity checks are scheduled, so there are none to keep to hours: say how many days \
             apart, too"
                .into()
        }
        (0, _) => "parity checks are no longer scheduled".into(),
        (days, None) => format!("parity is checked every {days} days, at any time of day"),
        (days, Some(hours)) => format!("parity is checked every {days} days, from {hours} only"),
    })
}

/// Pauses between check regions, so file I/O gets its turn.
const CHECK_PAUSE: Duration = Duration::from_millis(20);

/// The shares count as busy while the array devices had a read or write
/// this recently: the check then slows down.
const CHECK_BUSY_WINDOW: Duration = Duration::from_secs(2);

/// While the shares are busy, a check step is followed by a pause this many
/// times as long as it took (at least [`CHECK_BUSY_PAUSE`]), so the check
/// takes at most about a fifth of the disks' time. As md and Unraid slow a
/// check while there is other I/O.
const CHECK_BUSY_FACTOR: u32 = 4;
const CHECK_BUSY_PAUSE: Duration = Duration::from_secs(1);

/// Runs one region of the parity check in progress, if any (or starts a
/// scheduled one), and ends it at the end of the array. Returns whether
/// it did any checking.
fn check_step(shared: &Shared<'_>, one: &whose::One) -> bool {
    use crate::check::{Outcome, Policy};
    use crate::notify::Level;
    let array = &one.array;
    let checks = &one.checks;
    let notifier = &shared.options.notifier;
    let sb = array.superblock();
    let uuid = sb.array_uuid.to_string();
    // Not two at a time by the schedule: the other waits for its end.
    let running = |o: &Arc<whose::One>| o.checks.book().running.is_some();
    if sb.has_parity()
        && !shared.arrays().iter().any(running)
        && checks.due()
        && checks
            .start(&uuid, array.check_bytes(), Policy::Report, true)
            .is_ok()
    {
        notifier.notify(
            Level::Info,
            "A scheduled parity check started",
            match checks.book().hours {
                Some(hours) => format!(
                    "It runs from {hours}, and goes on the next day if it is not done by then; the \
                     shares stay available."
                ),
                None => "It runs in the background while the array is in use; the shares stay \
                         available."
                    .into(),
            },
        );
    }
    let book = checks.book();
    let time = crate::quiet::time_of_day();
    let out_of_hours = book.waits_for_hours(time).is_some();
    let Some(run) = book.running else {
        return false;
    };
    if run.array_uuid != uuid {
        checks.end(Outcome::Failed, Some("the array changed".into()));
        return false;
    }
    if run.paused || out_of_hours || array.check_blocked().is_some() {
        return false;
    }
    // Slowed while the shares are busy; at full speed again once they
    // are quiet.
    {
        let mut after = one.check_after.lock().unwrap();
        if array.quiet_for() >= CHECK_BUSY_WINDOW {
            *after = None;
        } else if after.is_some_and(|t| Instant::now() < t) {
            return false;
        }
    }
    if run.position < run.total {
        let began = Instant::now();
        match array.check_at(run.position, run.policy.engine()) {
            // The check may have been cancelled, or another started, while
            // the region was read: the step then counts for nothing.
            Ok((report, next)) => {
                checks.advance(&run, next, began.elapsed().as_millis() as u64, |f| {
                    f.add(&report)
                });
            }
            Err(e) => {
                let e = e.to_string();
                if checks.fail(&run, e.clone()).is_none() {
                    return false;
                }
                notifier.notify(
                    Level::Warning,
                    "The parity check stopped on an error",
                    format!("{e}. Start it again once the cause is dealt with."),
                );
                return false;
            }
        }
        let took = began.elapsed();
        if array.quiet_for() < CHECK_BUSY_WINDOW {
            let pause = (took * CHECK_BUSY_FACTOR).max(CHECK_BUSY_PAUSE);
            *one.check_after.lock().unwrap() = Some(Instant::now() + pause);
        } else {
            *one.check_after.lock().unwrap() = None;
            thread::sleep(CHECK_PAUSE);
        }
    }
    let done = checks.book().running.is_some_and(|r| r.position >= r.total);
    if done {
        if let Some(record) = checks.end(Outcome::Finished, None) {
            tell_check(shared, one, record);
        }
    }
    true
}

/// Tells how a check ended: with the files at the places where parity
/// disagreed, which takes a walk of the disks, so on a thread of its own.
fn tell_check(shared: &Shared<'_>, one: &whose::One, mut record: crate::check::Record) {
    let notifier = Arc::clone(&shared.options.notifier);
    if record.found.places.is_empty() {
        let (level, subject, body) = crate::notify::check_finished(&record);
        notifier.notify(level, subject, body);
        return;
    }
    // A disk that has no filesystem has no files there either.
    let mounted = shared.mounted_disks();
    let mounts: Vec<(String, Option<PathBuf>)> = shared
        .devices()
        .iter()
        .filter_map(|(slot, _)| {
            let at = mounted.iter().find(|(s, _)| s == slot);
            let formatted = shared
                .filesystems
                .lock()
                .unwrap()
                .get(slot)
                .is_some_and(|f| f.contents.is_some() || f.unknown);
            (at.is_some() || formatted).then(|| {
                let name = member_name(Member::Data(*slot));
                (name, at.map(|(_, at)| at.clone()))
            })
        })
        .collect();
    let checks = Arc::clone(&one.checks);
    thread::spawn(move || {
        let files = crate::damage::files_at(&record.found, &mounts);
        checks.set_files(&record, files.clone());
        record.files = Some(files);
        let (level, subject, body) = crate::notify::check_finished(&record);
        notifier.notify(level, subject, body);
    });
}

/// How long a shutdown waits for the programs that use the disks to end by
/// themselves, and then for those asked to, before they are killed: sessions
/// and services end meanwhile.
const SHUTDOWN_ASK: Duration = Duration::from_secs(15);
const SHUTDOWN_KILL: Duration = Duration::from_secs(40);
/// How long a refused request to end is taken up again if the system turns
/// out to go down: longer than systemd waits for it.
const END_REMEMBERED: Duration = Duration::from_secs(10 * 60);

/// Whether systemd is stopping this server's unit.
fn unit_stopping() -> bool {
    crate::system::managed()
        && crate::docker::system_programs()
            .run(
                "systemctl",
                &["show", "-P", "ActiveState", "paritas.service"],
            )
            .is_ok_and(|state| state.trim() == "deactivating")
}

/// Whether the system is being shut down or restarted.
fn system_stopping() -> bool {
    crate::docker::system_programs()
        .run("systemctl", &["list-jobs", "--no-legend", "--plain"])
        .inspect_err(|e| eprintln!("paritasd: whether the system goes down is not known: {e}"))
        .is_ok_and(|jobs| {
            jobs.lines()
                .any(|l| l.contains(" shutdown.target ") || l.contains(" umount.target "))
        })
}

/// Keeps and tells of data put right from parity that was in doubt after a
/// crash (see [`Array::take_doubtful`]).
fn tell_doubtful(shared: &Shared<'_>, one: &whose::One) {
    for (member, ranges) in one.array.take_doubtful() {
        let name = member_name(member);
        let ranges: Vec<[u64; 2]> = ranges.iter().map(|r| [r.start, r.end]).collect();
        let bytes: u64 = ranges.iter().map(|r| r[1] - r[0]).sum();
        shared.options.suspects.add(&name, ranges, now_secs());
        shared.options.notifier.notify(
            crate::notify::Level::Warning,
            format!("{} may have damaged data", capitalise_first(&name)),
            format!(
                "{} could not be read, just where files were being written when the server last \
                 went down. They were made again from parity, which may not be right there. \
                 `paritas lost` names the files: compare them with a backup.",
                crate::notify::human_bytes(bytes)
            ),
        );
    }
}

/// The thread asking the registries, if one was started.
struct Asking(Option<thread::JoinHandle<()>>);

impl Asking {
    fn is_running(&self) -> bool {
        self.0.as_ref().is_some_and(|t| !t.is_finished())
    }
}

/// What [`look_after`] remembers of an array from one time to the next.
struct Kept {
    /// When the dirty bitmap was last cleaned.
    clean: Instant,
    /// The disks last seen (see [`take_back_found`]).
    #[allow(clippy::type_complexity)]
    seen: (Option<u64>, Option<Vec<(PathBuf, String)>>),
}

impl Default for Kept {
    fn default() -> Kept {
        Kept {
            clean: Instant::now(),
            seen: (None, None),
        }
    }
}

/// Does the next piece of what an array has to do beside reads and writes:
/// catching up, a rebuild, a parity check. Returns whether there was any; if
/// not, it can be left alone for a moment.
fn look_after(
    shared: &Shared<'_>,
    one: &whose::One,
    kept: &mut Kept,
    events: &mut impl FnMut(Event),
) -> bool {
    let array = &one.array;
    let mut worked = false;
    // Missing disks found again are taken back as soon as they appear.
    take_back_found(shared, one, &mut kept.seen, events);
    tell_doubtful(shared, one);
    // What the start, or a disk coming back, left to do comes first:
    // until it is done, no operation step or check runs.
    let catching_up = array.catching_up().is_some() || array.plan_doubted();
    if catching_up {
        catch_up_step(shared, one, events);
    }
    match if catching_up { Ok(None) } else { array.step() } {
        Ok(Some(report)) => {
            worked = report.reached > report.from;
            one.measure(&report);
            if let Some(why) = &report.set_aside {
                shared.options.notifier.notify(
                    crate::notify::Level::Alert,
                    "An operation cannot go on",
                    format!(
                        "{why}. It is set aside and the others go on; it is tried again \
                         when a disk is replaced or comes back, or at the next start."
                    ),
                );
                events(Event::Error(format!("set aside: {why}")));
            }
            events(Event::Step(report));
        }
        Ok(None) => {}
        Err(e) => {
            events(Event::Error(format!("operation step failed: {e}")));
            thread::sleep(Duration::from_secs(5));
        }
    }
    // A parity check runs only while no rebuild or fold does.
    worked |= catching_up;
    if !worked && !array.has_operations() {
        worked = check_step(shared, one);
    }
    if kept.clean.elapsed() >= CLEAN_INTERVAL {
        if let Err(e) = array.clean_idle() {
            events(Event::Error(format!(
                "cleaning the dirty bitmap failed: {e}"
            )));
        }
        kept.clean = Instant::now();
    }
    worked
}

/// Runs operations and cleaning until a stop is asked for and allowed.
fn maintain(shared: &Shared<'_>, said: &mpsc::Receiver<Event>, events: &mut impl FnMut(Event)) {
    let (stop, exit) = (shared.stop, shared.exit);
    let mut kept = Kept::default();
    let mut refused = None::<String>;
    let mut going_down = None::<Instant>;
    // When ending was refused, and when it was last looked at whether the
    // system goes down after all: systemd asks only once.
    let mut end_refused = None::<(Instant, Instant)>;
    loop {
        if let Some((since, looked)) = &mut end_refused {
            if since.elapsed() > END_REMEMBERED {
                end_refused = None;
            } else if looked.elapsed() > Duration::from_secs(3) {
                *looked = Instant::now();
                if system_stopping() {
                    eprintln!("paritasd: the system goes down: ending after all");
                    exit.store(true, Ordering::Relaxed);
                }
            }
        }
        if stop.load(Ordering::Relaxed) || exit.load(Ordering::Relaxed) {
            let mut busy: Vec<String> = shared
                .formatting
                .lock()
                .unwrap()
                .map(|slot| format!("{} is being formatted", member_name(Member::Data(slot))))
                .into_iter()
                .collect();
            // A look at a filesystem is cut short; a repair is let end.
            let asked = Instant::now();
            while let Some((slot, repair)) = shared.fs_check_running() {
                if repair || asked.elapsed() > Duration::from_secs(20) {
                    busy.push(format!(
                        "the filesystem on {} is being {}",
                        member_name(Member::Data(slot)),
                        if repair { "repaired" } else { "checked" }
                    ));
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            // The mover stops after the file it is moving.
            if busy.is_empty() && shared.options.mover.is_running() {
                shared.options.mover.stop();
                let asked = Instant::now();
                while shared.options.mover.is_running() && asked.elapsed() < Duration::from_secs(30)
                {
                    thread::sleep(Duration::from_millis(100));
                }
                if shared.options.mover.is_running() {
                    busy.push("the mover is finishing a file".into());
                }
            }
            // So does the comparing of files, soon: it sees the stop asked
            // for between two pieces.
            shared.stop_undelete();
            let asked = Instant::now();
            while shared.sums_busy.load(Ordering::SeqCst)
                || shared.conversion_busy()
                || shared.undelete_runs()
                || shared.walking.load(Ordering::SeqCst) > 0
            {
                if asked.elapsed() > Duration::from_secs(60) {
                    busy.push("a file is being compared with its checksum".into());
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            // Virtual machines and Docker's containers hold files on the
            // disks: stopped first, and started again if the stop is
            // refused.
            let mut guests_stopped = false;
            if busy.is_empty() {
                guests_stopped = true;
                busy.extend(shared.stop_docker_and_vms());
            }
            if busy.is_empty() {
                busy = shared
                    .devices()
                    .iter()
                    .filter_map(|(slot, path)| {
                        let ours = shared
                            .mount_root
                            .as_deref()
                            .map(|root| crate::fs::mount_point(root, *slot));
                        in_use(&device_name(path), ours.as_deref())
                    })
                    .collect();
            }
            if busy.is_empty() {
                match shared.unmount_all() {
                    Ok(()) => {
                        // Last check: nothing may hold a device, whatever
                        // the mount table said.
                        let held: Vec<String> = shared
                            .devices()
                            .iter()
                            .filter(|(_, path)| held_exclusively(&locking::inner(path)))
                            .map(|(slot, path)| {
                                format!(
                                    "{} ({}) is still mounted (perhaps in another mount namespace) or held open",
                                    member_name(Member::Data(*slot)),
                                    path.display()
                                )
                            })
                            .collect();
                        // Stopping cleanly: what each filesystem is now, to
                        // notice one written elsewhere. Where none was opened,
                        // what was kept last still holds.
                        let signatures = &shared.options.signatures;
                        let uuid = shared.main.array.uuid();
                        let keep = held.is_empty() && !shared.waiting();
                        if keep {
                            signatures.keep(&uuid, &shared.readable(&shared.devices()));
                        }
                        let held = match held.is_empty() {
                            true => shared.close_all(),
                            false => held,
                        };
                        if held.is_empty() {
                            return;
                        }
                        if keep {
                            // Not stopped after all.
                            signatures.changed(&uuid, &[]);
                        }
                        shared.mount_all(events);
                        shared.sync_shares(events);
                        busy = held;
                    }
                    Err(why) => busy.push(why),
                }
            }
            // Ended by systemd, with the system or alone: that does not take
            // no for an answer, so it is tried again, and nothing is started
            // meanwhile. Docker, which waits for this server's unit, could not
            // be: it would only be waited for.
            let ended = exit.load(Ordering::Relaxed);
            let system_ends = ended && system_stopping();
            let ended = system_ends || (ended && unit_stopping());
            if guests_stopped && !ended {
                shared.start_docker_and_vms();
            }
            shared.options.transfers.set_ending(false);
            let why = busy.join("; ");
            *shared.refused.lock().unwrap() = Some(format!("not stopping: {why}"));
            if refused.as_ref() != Some(&why) {
                events(Event::StopRefused(format!(
                    "not stopping while the array is in use: {why}"
                )));
                refused = Some(why);
            }
            // The system goes down: it kills this server before long, and the
            // array would be left unclean. What uses the disks is ended.
            if system_ends {
                let since = *going_down.get_or_insert_with(Instant::now);
                let now = since.elapsed() > SHUTDOWN_KILL;
                if since.elapsed() > SHUTDOWN_ASK {
                    for point in shared.points() {
                        let ended = crate::fs::end_users_of(&point, now);
                        if !ended.is_empty() {
                            eprintln!(
                                "paritasd: the system goes down: {} {}, using {}",
                                if now { "killed" } else { "ended" },
                                ended.join(", "),
                                point.display()
                            );
                        }
                    }
                    // What is mounted in a disk holds it as well, with no
                    // program to end.
                    let disks = shared.disk_mounts().into_iter().map(|(_, at)| at);
                    let pools = shared.mounted_pools().into_iter().map(|(_, at)| at);
                    let fast = shared.cache_point().into_iter().chain(pools);
                    for point in disks.chain(fast).filter(|_| now) {
                        for inside in crate::fs::mounts_inside(&point) {
                            eprintln!(
                                "paritasd: the system goes down: releasing {}",
                                inside.display()
                            );
                            let _ = crate::fs::unmount_lazy(&inside);
                        }
                    }
                }
            }
            if ended {
                thread::sleep(Duration::from_secs(2));
                continue;
            }
            // In one step: systemd asks twice within moments, by the control
            // socket and then by a signal, and the second must not be lost.
            if exit.swap(false, Ordering::SeqCst) {
                end_refused = Some((Instant::now(), Instant::now()));
            }
            stop.store(false, Ordering::Relaxed);
        }
        if shared.opened_now() {
            shared.come_up(events);
        }
        let worked = look_after(shared, &shared.main, &mut kept, events);
        said.try_iter().for_each(&mut *events);
        if !worked {
            thread::sleep(Duration::from_millis(200));
        }
    }
}

/// Tells which disks were brought back, and which could not be. Those in
/// `unserved` have no device until the next start.
fn tell_brought_back(
    done: &crate::runtime::BroughtBack,
    array: &Array,
    options: &ServeOptions,
    unserved: &[Member],
    events: &mut impl FnMut(Event),
) {
    let (notice, left) = crate::catch_up::brought_back(done, array.record_unit());
    if let Some((level, subject, mut body)) = notice {
        if !unserved.is_empty() {
            let names: Vec<String> = unserved.iter().map(|m| member_name(*m)).collect();
            body += &format!(
                " The files on {} are there once the array was stopped and started.",
                crate::names::list(&names)
            );
        }
        events(Event::Note(format!("{subject}. {body}")));
        options.notifier.notify(level, subject, body);
    }
    for why in left {
        events(Event::Error(why.clone()));
        options.notifier.notify(
            crate::notify::Level::Warning,
            "A disk cannot be brought back yet",
            why,
        );
    }
}

/// Does a piece of what the array catches up on, and tells when it is done.
fn catch_up_step(shared: &Shared<'_>, one: &whose::One, events: &mut impl FnMut(Event)) {
    let array = &one.array;
    let notifier = &shared.options.notifier;
    match array.catch_up() {
        Ok(Some(crate::runtime::CatchUpEvent::BroughtBack(done))) => {
            // One the array was started without has no device yet.
            let unserved: Vec<Member> = done
                .members
                .iter()
                .filter(|m| {
                    let served = |s| shared.devices().iter().any(|(d, _)| d == s);
                    matches!(m, Member::Data(s) if !served(s))
                })
                .copied()
                .collect();
            tell_brought_back(&done, array, shared.options, &unserved, events);
        }
        Ok(Some(crate::runtime::CatchUpEvent::Resynced(done))) => {
            let name = one.name();
            events(Event::Note(format!(
                "{}resync done: {} parity byte(s) corrected",
                name.as_ref().map(|n| format!("{n}: ")).unwrap_or_default(),
                done.found.mismatched
            )));
            for (level, subject, body) in crate::catch_up::resynced(&done, array) {
                let subject = match &name {
                    Some(name) => match subject.strip_prefix("The array ") {
                        Some(rest) => format!("{name} {rest}"),
                        None => format!("{subject}: {name}"),
                    },
                    None => subject,
                };
                notifier.notify(level, subject, body);
            }
        }
        Ok(_) => {}
        Err(e) => {
            events(Event::Error(format!("catching up failed: {e}")));
            thread::sleep(Duration::from_secs(5));
        }
    }
}

/// The disks on the system, each with the kernel's sequence number for it
/// (`diskseq`: new each time a disk appears), and those of them not in
/// `before` (none if `before` is `None`, the first look); `before` becomes
/// them.
fn appeared_disks(before: &mut Option<Vec<(PathBuf, String)>>) -> Vec<PathBuf> {
    let now: Vec<(PathBuf, String)> = crate::scan::candidates()
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            let seq = p
                .file_name()
                .and_then(|n| {
                    std::fs::read_to_string(Path::new("/sys/class/block").join(n).join("diskseq"))
                        .ok()
                })
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            (p, seq)
        })
        .collect();
    let new = match before {
        Some(b) => now
            .iter()
            .filter(|d| !b.contains(d))
            .map(|(p, _)| p.clone())
            .collect(),
        None => Vec::new(),
    };
    *before = Some(now);
    new
}

/// When the kernel reports a device change, looks among the disks that
/// appeared since the last look (plugged in again, or found again after a
/// reset; not one there all along, such as a disk that failed and is
/// still attached) for a missing member's disk, and takes it back (see
/// [`Array::take_back`]).
#[allow(clippy::type_complexity)]
fn take_back_found(
    shared: &Shared<'_>,
    one: &whose::One,
    last_seen: &mut (Option<u64>, Option<Vec<(PathBuf, String)>>),
    events: &mut impl FnMut(Event),
) {
    let array = &one.array;
    let sb = array.superblock();
    let present = array.devices();
    let missing: Vec<paritas_core::format::Uuid> = sb
        .members
        .iter()
        .filter(|e| e.state.is_missing() && !present.iter().any(|(m, _)| *m == e.member))
        .map(|e| e.uuid)
        .collect();
    let seq = std::fs::read_to_string("/sys/kernel/uevent_seqnum")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    if last_seen.1.is_some() && seq.is_some() && seq == last_seen.0 {
        return;
    }
    last_seen.0 = seq;
    // Kept up to date even while nothing is missing, so that a disk that
    // goes and comes back between two looks is not taken for one there
    // all along.
    let appeared = appeared_disks(&mut last_seen.1);
    if missing.is_empty() || appeared.is_empty() {
        return;
    }
    let ours: Vec<PathBuf> = present
        .iter()
        .filter_map(|(_, p)| std::fs::canonicalize(p).ok())
        .collect();
    let others: Vec<PathBuf> = appeared
        .into_iter()
        .filter(|p| !std::fs::canonicalize(p).is_ok_and(|c| ours.contains(&c)))
        .collect();
    for (path, probe) in crate::scan::probe_all(&others) {
        let crate::scan::Probe::Member { superblock, .. } = probe else {
            continue;
        };
        if superblock.array_uuid != sb.array_uuid || !missing.contains(&superblock.member_uuid) {
            continue;
        }
        match array.take_back(&path) {
            Ok(Some(member)) => {
                let name = capitalise_first(&member_name(member));
                events(Event::Note(format!(
                    "{name} ({}) was found again: bringing it up to date",
                    path.display()
                )));
                shared.options.notifier.notify(
                    crate::notify::Level::Info,
                    format!("{name} was found again"),
                    if sb.has_parity() {
                        format!(
                            "Its disk ({}) is back. What was written to it while it was gone \
                             is being rebuilt; until then its data is read from parity.",
                            path.display()
                        )
                    } else {
                        format!("Its disk ({}) is back.", path.display())
                    },
                );
            }
            Ok(None) => {}
            Err(e) => events(Event::Error(format!(
                "{} looks like a missing disk of the array, but cannot be taken back: {e}",
                path.display()
            ))),
        }
    }
}

fn plural_disks(n: usize) -> String {
    if n == 1 {
        "1 disk".into()
    } else {
        format!("{n} disks")
    }
}

#[cfg(test)]
mod tests {
    use super::{not_found_refusal, same_disk};

    #[test]
    fn readings_of_another_disk_are_told_apart() {
        assert!(same_disk(Some("A1"), Some("A1")));
        assert!(!same_disk(Some("A1"), Some("B2")));
        assert!(same_disk(None, Some("A1")));
        assert!(same_disk(Some("A1"), None));
    }

    #[test]
    fn a_start_refusal_says_what_starting_anyway_does() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let data = not_found_refusal(&names(&["disk 3"]));
        assert!(
            data.contains("files on disk 3 are served from parity"),
            "{data}"
        );
        assert!(!data.contains("parity disk"), "{data}");
        let parity = not_found_refusal(&names(&["parity P"]));
        assert!(
            parity.contains("one parity disk fewer until it is back or replaced"),
            "{parity}"
        );
        assert!(!parity.contains("served from parity"), "{parity}");
        let both = not_found_refusal(&names(&["disk 1", "parity Q"]));
        assert!(both.contains("served from parity") && both.contains("parity disk fewer"));
        assert!(both.contains("Put them back"), "{both}");
    }
}
