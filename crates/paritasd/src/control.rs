//! The control API: how the `paritas` command (and later the web UI) talks
//! to a running `paritas serve`.
//!
//! The server listens on a Unix socket, [`DEFAULT_SOCKET`], in a directory
//! only root can enter, so only root can connect. Each connection carries
//! one request: the client sends one line of JSON (a [`Request`]), and the
//! server answers with one line of JSON (a [`Response`]) and closes.
//!
//! ```text
//! → {"request":"status"}
//! ← {"status":{"array_uuid":"…","generation":12,…}}
//! → {"request":"replace","member":"disk2","disk":"/dev/sdf","force":false}
//! ← {"done":"disk 2 replaced by /dev/sdf; rebuilding in the background"}
//! ← {"error":"disk 2 is active; only a missing member can be replaced"}
//! ```

use crate::names::{member_name, state_name};
use crate::runtime::Array;
use paritas_core::recovery::Member;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Where `paritas serve` listens by default.
pub const DEFAULT_SOCKET: &str = "/run/paritas/control.sock";

/// A request to the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "snake_case")]
pub enum Request {
    /// The array's live state.
    Status,
    /// Replace a missing member with a new disk and rebuild it in the
    /// background (see [`Array::replace`]).
    Replace {
        /// The member, by name: `disk2`, `P`, `Q`, `parity3`.
        member: String,
        /// The new disk, whose contents are destroyed.
        disk: PathBuf,
        /// Allow a disk that is not blank.
        force: bool,
    },
    /// Create an array on unassigned disks and start it: only while no
    /// array is found. Disks that are not blank are refused unless `erase`
    /// is set, and disks in use always are.
    Create {
        /// The parity disks, in row order (P, then Q).
        parity: Vec<PathBuf>,
        /// The data disks, in slot order.
        data: Vec<PathBuf>,
        /// Erase disks that are not blank.
        #[serde(default)]
        erase: bool,
    },
    /// Accept stale data disks (out of date: marked missing, but found) as
    /// they are, rebuild every parity row from the data, and start the
    /// array. What was written to them while missing is lost. Only while
    /// the array is stopped.
    Trust {
        /// The data disks, as status names them: "disk 2", "disk2".
        members: Vec<String>,
    },
    /// Add a disk to the stopped array as a new data disk, then start the
    /// array; the disk is folded into parity in the background. Refused
    /// while the array runs, and for disks that are not blank unless
    /// `erase` is set.
    AddDisk {
        /// The disk.
        disk: PathBuf,
        /// Erase it if it is not blank.
        #[serde(default)]
        erase: bool,
    },
    /// Stop serving and stop the array cleanly. Refused while an array
    /// device is in use. The server keeps running, ready to start the
    /// array again, unless `exit` is set.
    Stop {
        /// End the server too (once the array is stopped).
        #[serde(default)]
        exit: bool,
    },
    /// Start the stopped array and serve it.
    Start {
        /// Start even though members were not found: they are marked
        /// missing, emulated from parity, and must be rebuilt.
        #[serde(default)]
        force: bool,
    },
    /// The disks that are not in use by the array, and what is on them:
    /// candidates for replacing a member.
    Disks,
    /// Spin a disk that is not in the array down and detach it, so that it
    /// can be pulled out (see [`crate::hotplug`]).
    Detach {
        /// The disk.
        disk: PathBuf,
    },
    /// Look for disks put in since (see [`crate::hotplug::rescan`]).
    Rescan,
    /// Read the health of the array's disks now (see [`crate::health`]),
    /// and answer with the status.
    CheckHealth,
    /// Start, pause, resume or cancel a parity check run while the array
    /// is served (see [`crate::check`]), or set how often one is run.
    ParityCheck {
        /// `start`, `pause`, `resume`, `cancel` or `schedule`.
        action: String,
        /// For `start`: `report` (the default), `rewrite` or `repair`.
        #[serde(default)]
        policy: Option<String>,
        /// For `schedule`: days between checks, 0 for none.
        #[serde(default)]
        every_days: Option<u32>,
    },
    /// Make a filesystem on a data disk's array device, which must have
    /// none, and mount it.
    Format {
        /// The data disk, by name: `disk2`.
        member: String,
        /// `xfs` (the default), `btrfs` or `ext4`.
        filesystem: Option<String>,
    },
    /// The user shares (see [`crate::shares`]).
    Shares,
    /// Create a share, or change its settings, and mount it.
    SaveShare {
        /// Its settings.
        config: crate::shares::ShareConfig,
    },
    /// Remove an empty share: its folder on each disk, and its settings.
    RemoveShare {
        /// Its name.
        name: String,
    },
    /// The users who may use the shares (see [`crate::users`]).
    Users,
    /// Add a user.
    AddUser {
        /// Their name.
        name: String,
        /// Their password.
        password: String,
    },
    /// Change a user's password.
    SetPassword {
        /// Their name.
        name: String,
        /// The new password.
        password: String,
    },
    /// Remove a user, and take them off every share's lists.
    RemoveUser {
        /// Their name.
        name: String,
    },
    /// The system's settings (see [`crate::system`]).
    System,
    /// Change the system's settings (on the Paritas OS only).
    SetSystem {
        /// The new settings, all of them.
        settings: crate::system::SystemSettings,
    },
    /// Set root's password (on the Paritas OS only).
    SetRootPassword {
        /// The password.
        password: String,
    },
    /// Set the system clock, when NTP does not keep it (on the Paritas OS
    /// only): for boards without a clock battery or internet.
    SetClock {
        /// Seconds since 1970.
        time: u64,
    },
    /// The notifications kept (see [`crate::notify`]).
    Notifications,
    /// Mark notifications read.
    ReadNotifications {
        /// Which, by number; all if `None`.
        #[serde(default)]
        ids: Option<Vec<u64>>,
    },
    /// Empty the notification history.
    ClearNotifications,
    /// Make a notification: kept and sent like the server's own.
    Notify {
        /// How urgent it is.
        level: crate::notify::Level,
        /// What happened, in a line.
        subject: String,
        /// More about it.
        #[serde(default)]
        body: String,
    },
    /// Where notifications are sent (secrets hidden).
    NotifySettings,
    /// Change where notifications are sent. Secrets given as
    /// [`crate::notify::KEPT`] keep their value.
    SetNotifySettings {
        /// The new settings, all of them.
        settings: crate::notify::Settings,
    },
    /// Send a test notification to every destination of `settings`, or of
    /// those saved.
    TestNotify {
        /// The settings to try, unsaved; those saved if `None`.
        #[serde(default)]
        settings: Option<crate::notify::Settings>,
    },
    /// A member's disk: its health now, its history, and its self-tests.
    DiskDetail {
        /// The member, by name: `disk2`, `P`, `parity P`.
        member: String,
    },
    /// Start a SMART self-test on a member's disk, or stop the one running.
    SelfTest {
        /// The member, by name.
        member: String,
        /// Which test, or `abort`.
        test: crate::health::SelfTest,
    },
}

impl Request {
    /// Whether answering it changes nothing (on the disks or in the
    /// settings), so what was read from the disks can be reused.
    pub fn only_reads(&self) -> bool {
        matches!(
            self,
            Request::Status
                | Request::Disks
                | Request::Shares
                | Request::Users
                | Request::System
                | Request::Notifications
                | Request::NotifySettings
                | Request::DiskDetail { .. }
        )
    }
}

/// The server's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    /// The answer to [`Request::Status`].
    Status(ArrayStatus),
    /// The answer to [`Request::Disks`].
    Disks(Vec<DiskInfo>),
    /// The answer to [`Request::Shares`].
    Shares(Vec<crate::shares::ShareStatus>),
    /// The answer to [`Request::Users`].
    Users(Vec<String>),
    /// The answer to [`Request::System`].
    System(crate::system::SystemInfo),
    /// The answer to [`Request::Notifications`].
    Notifications(crate::notify::NotificationList),
    /// The answer to [`Request::NotifySettings`].
    NotifySettings(crate::notify::NotifyInfo),
    /// The answer to [`Request::DiskDetail`].
    DiskDetail(DiskDetail),
    /// The answer to [`Request::Status`] while the server runs with the
    /// array stopped.
    Stopped(StoppedStatus),
    /// The request was carried out; a message for the user.
    Done(String),
    /// The request failed; why.
    Error(String),
}

/// A member's disk, in detail.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskDetail {
    /// The member's name, such as `disk 2`.
    pub name: String,
    /// Its disk, if present.
    pub disk: Option<PathBuf>,
    /// Its health, as last read.
    pub health: Option<crate::health::DiskHealth>,
    /// Its health history, oldest first: kept per disk (by serial number),
    /// so it follows the disk.
    pub history: Vec<crate::health::HealthRecord>,
    /// Its self-tests.
    pub self_tests: crate::health::SelfTests,
}

/// A running array's state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrayStatus {
    /// The serving process.
    pub pid: u32,
    /// The array's UUID.
    pub array_uuid: String,
    /// The current superblock generation.
    pub generation: u64,
    /// Region size in bytes.
    pub region_size: u64,
    /// Every member, in order: data disks, then parity.
    pub members: Vec<MemberStatus>,
    /// The array devices being served.
    pub devices: Vec<DeviceStatus>,
    /// How many more disk failures the array survives; `None` if data is
    /// already lost.
    pub spare_redundancy: Option<usize>,
    /// Members being rebuilt, by name.
    pub rebuilding: Vec<String>,
    /// Regions marked dirty (being written, or not yet resynchronised).
    pub dirty_regions: u64,
    /// Bytes where parity is in doubt after a crash while a data disk was
    /// missing (see [`Array::parity_in_doubt`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub parity_in_doubt: u64,
    /// Parity checks: the one in progress, the schedule and the history.
    #[serde(default)]
    pub parity_check: CheckInfo,
}

/// Parity checks, as the status shows them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckInfo {
    /// The check in progress.
    pub running: Option<crate::check::Running>,
    /// Whether it waits for a rebuild or fold to finish first, or for
    /// missing disks.
    #[serde(default)]
    pub waiting: bool,
    /// Why it waits ("disk 2 is not in use").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    /// Days between scheduled checks; 0 for none.
    pub every_days: u32,
    /// When the next scheduled check starts (Unix seconds).
    pub next_due: Option<u64>,
    /// Past checks, newest first (at most 20).
    pub history: Vec<crate::check::Record>,
}

impl CheckInfo {
    /// From the books.
    pub fn of(book: crate::check::Book) -> CheckInfo {
        CheckInfo {
            running: book.running,
            waiting: false,
            waiting_for: None,
            every_days: book.every_days,
            next_due: book.next_due,
            history: book.history.into_iter().rev().take(20).collect(),
        }
    }
}

/// The array as found on the disks while the server runs with it stopped.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoppedStatus {
    /// The server process.
    pub pid: u32,
    /// The array found, if any.
    pub array_uuid: Option<String>,
    /// Its superblock generation.
    pub generation: u64,
    /// Whether it was stopped cleanly.
    pub clean: bool,
    /// Every member, in order, with the disk it was found on.
    pub members: Vec<MemberStatus>,
    /// Members expected but not found: starting marks them missing.
    pub not_found: Vec<String>,
    /// Missing members found again, out of date only where they were
    /// written while missing: starting brings them back.
    #[serde(default)]
    pub returning: Vec<String>,
    /// How many more disk failures the array survives once started; `None`
    /// if data is lost.
    pub spare_redundancy: Option<usize>,
    /// Why it cannot be started, if it cannot.
    pub problem: Option<String>,
    /// Why the last start failed, or serving ended, if it did.
    pub last_error: Option<String>,
}

/// The error a server with the array stopped answers requests that need it
/// running with.
pub const ARRAY_STOPPED: &str = "the array is stopped: start it first (paritas start)";

/// One member's state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberStatus {
    /// Its name, such as `disk 2` or `parity P`.
    pub name: String,
    /// Its state: `active`, `missing`, `rebuilding`, …
    pub state: String,
    /// Its disk, if present.
    pub disk: Option<PathBuf>,
    /// Size of its data region in bytes.
    pub bytes: u64,
    /// Progress of its operation in bytes, if it has one.
    pub checkpoint: Option<u64>,
    /// Read errors corrected since start.
    pub read_errors: u64,
    /// Why its operation is set aside, if it could not go on (see
    /// [`Array::set_aside`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_aside: Option<String>,
    /// Its disk's health, as last read; `None` if not read yet.
    #[serde(default)]
    pub health: Option<crate::health::DiskHealth>,
}

/// One array device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceStatus {
    /// The data disk it serves, such as `disk 2`.
    pub name: String,
    /// The block device.
    pub path: PathBuf,
    /// Its size in bytes.
    pub bytes: u64,
    /// Whether its disk is missing, so it is emulated from parity.
    pub emulated: bool,
    /// What is on it: a filesystem type such as `xfs`, or `partitioned
    /// (gpt)`; `None` if nothing was found (it needs formatting).
    #[serde(default)]
    pub filesystem: Option<String>,
    /// Where it is mounted, if it is.
    #[serde(default)]
    pub mount_point: Option<PathBuf>,
    /// Space on its filesystem, if mounted.
    #[serde(default)]
    pub space: Option<crate::fs::Space>,
    /// Why it is not mounted, if mounting it failed.
    #[serde(default)]
    pub mount_error: Option<String>,
    /// Whether the server has yet to look at what is on it (just after a
    /// start): `filesystem` is then unknown, not empty.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

/// A disk that is not in use by the array.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskInfo {
    /// The block device.
    pub path: PathBuf,
    /// Its size in bytes.
    pub bytes: u64,
    /// Its model, or for a device-mapper device its name, if known.
    pub model: Option<String>,
    /// Its serial number, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// How it is attached, if known: `usb`, `sata`, `sas`, `nvme`, `mmc` or
    /// `virtio`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// For a USB disk, the speed of its USB link in Mbit/s: 480 is USB 2,
    /// 5000 and more USB 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_mbps: Option<u32>,
    /// What is on it.
    pub contents: DiskContents,
}

/// What is on a disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiskContents {
    /// Nothing: its first and last MiB are zeros.
    Blank,
    /// A member of this array that is not in use, such as a disk that
    /// dropped out and came back. It can be re-added as that member.
    ThisArray {
        /// The member, such as `disk 2`.
        member: String,
    },
    /// A member of another array.
    OtherArray {
        /// That array.
        array_uuid: String,
        /// The member, such as `disk 2`.
        member: String,
    },
    /// A partition table, filesystem or other data.
    Data,
    /// In use by the system: it or one of its partitions is mounted, or
    /// another device (LVM, device-mapper, RAID) is built on it.
    InUse {
        /// By what, as far as is known.
        why: String,
    },
    /// It could not be read, or its array metadata is damaged.
    Unreadable {
        /// Why.
        why: String,
    },
}

impl ArrayStatus {
    /// The state of `array`, served as `devices` (slot, block device).
    pub fn of(array: &Array, devices: &[(usize, PathBuf)]) -> ArrayStatus {
        let sb = array.superblock();
        let present: Vec<(Member, PathBuf)> = array.devices();
        let read_errors = array.read_errors();
        let set_aside: std::collections::BTreeMap<Member, String> =
            array.set_aside().into_iter().collect();
        let health = array.health();
        let mut entries = sb.members.clone();
        entries.sort_by_key(|e| e.member);
        let members = entries
            .iter()
            .map(|e| MemberStatus {
                name: member_name(e.member),
                state: state_name(e.state),
                disk: present
                    .iter()
                    .find(|(m, _)| *m == e.member)
                    .map(|(_, p)| p.clone()),
                bytes: e.data_region_bytes,
                checkpoint: e.state.has_checkpoint().then_some(e.checkpoint),
                read_errors: read_errors.get(&e.member).copied().unwrap_or(0),
                set_aside: set_aside.get(&e.member).cloned(),
                health: None,
            })
            .collect();
        let slots = array.data_slots();
        let devices = devices
            .iter()
            .filter_map(|(slot, path)| {
                let info = slots.iter().find(|i| i.slot == *slot)?;
                Some(DeviceStatus {
                    name: member_name(Member::Data(*slot)),
                    path: path.clone(),
                    bytes: info.bytes,
                    emulated: !info.present,
                    filesystem: None,
                    mount_point: None,
                    space: None,
                    mount_error: None,
                    pending: false,
                })
            })
            .collect();
        ArrayStatus {
            pid: std::process::id(),
            array_uuid: sb.array_uuid.to_string(),
            generation: sb.generation,
            region_size: sb.region_size,
            members,
            devices,
            spare_redundancy: health.spare_redundancy,
            rebuilding: health.rebuilding.into_iter().map(member_name).collect(),
            dirty_regions: array.dirty_regions(),
            parity_in_doubt: array.parity_in_doubt(),
            parity_check: CheckInfo::default(),
        }
    }
}

/// Why a request could not be made.
#[derive(Debug)]
pub enum ClientError {
    /// No server is running (no socket, or nothing listening on it).
    NotRunning,
    /// Anything else: permission denied, a broken connection, a bad answer.
    Failed(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::NotRunning => f.write_str("paritas serve is not running"),
            ClientError::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ClientError {}

#[cfg(unix)]
pub use unix::{Server, request};

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::{Error, Result};
    use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    /// How long a client waits for an answer.
    const CLIENT_TIMEOUT: Duration = Duration::from_secs(120);

    /// Largest request accepted, in bytes.
    const MAX_REQUEST: u64 = 64 << 10;

    /// How long the server waits for a request to arrive.
    const SERVER_TIMEOUT: Duration = Duration::from_secs(10);

    /// Sends one request and returns the answer.
    pub fn request(path: &Path, req: &Request) -> std::result::Result<Response, ClientError> {
        let failed = |what: &str, e: std::io::Error| {
            ClientError::Failed(format!("{}: {what}: {e}", path.display()))
        };
        let mut stream = match UnixStream::connect(path) {
            Ok(s) => s,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                return Err(ClientError::NotRunning);
            }
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                return Err(ClientError::Failed(format!(
                    "{}: permission denied (run as root)",
                    path.display()
                )));
            }
            Err(e) => return Err(failed("connect", e)),
        };
        let _ = stream.set_read_timeout(Some(CLIENT_TIMEOUT));
        let mut line = serde_json::to_string(req).expect("requests serialise");
        line.push('\n');
        stream
            .write_all(line.as_bytes())
            .map_err(|e| failed("send", e))?;
        let mut answer = String::new();
        BufReader::new(stream)
            .read_line(&mut answer)
            .map_err(|e| failed("receive", e))?;
        serde_json::from_str(&answer)
            .map_err(|e| ClientError::Failed(format!("{}: bad answer: {e}", path.display())))
    }

    /// A listening control socket. Removed when dropped.
    #[derive(Debug)]
    pub struct Server {
        listener: UnixListener,
        path: PathBuf,
    }

    impl Server {
        /// Creates the socket (and its directory, root only). Refuses if
        /// another server is answering on it; removes a stale one.
        pub fn bind(path: &Path) -> Result<Server> {
            let io = |what| {
                let path = path.to_path_buf();
                move |e| Error::Io {
                    path,
                    action: what,
                    source: e,
                }
            };
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(io("create the socket directory"))?;
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(io("restrict the socket directory"))?;
            }
            if path.exists() {
                if UnixStream::connect(path).is_ok() {
                    return Err(Error::State(format!(
                        "another paritas serve is already running (it answers on {})",
                        path.display()
                    )));
                }
                std::fs::remove_file(path).map_err(io("remove a stale socket"))?;
            }
            let listener = UnixListener::bind(path).map_err(io("listen"))?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(io("restrict the socket"))?;
            listener
                .set_nonblocking(true)
                .map_err(io("make the socket non-blocking"))?;
            Ok(Server {
                listener,
                path: path.to_path_buf(),
            })
        }

        /// The socket's path.
        pub fn path(&self) -> &Path {
            &self.path
        }

        /// Answers requests, each on its own thread, until `done` is set.
        /// Returns once every request being answered has been.
        pub fn run(&self, done: &AtomicBool, handle: impl Fn(Request) -> Response + Sync) {
            let handle = &handle;
            thread::scope(|s| {
                while !done.load(Ordering::SeqCst) {
                    match self.listener.accept() {
                        Ok((stream, _)) => {
                            s.spawn(move || answer(stream, handle));
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(100));
                        }
                        Err(e) => {
                            eprintln!("paritasd: control socket: {e}");
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            });
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn answer(stream: UnixStream, handle: &impl Fn(Request) -> Response) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(SERVER_TIMEOUT));
        let mut line = String::new();
        let read = BufReader::new((&stream).take(MAX_REQUEST)).read_line(&mut line);
        let response = match read {
            Ok(_) => match serde_json::from_str::<Request>(&line) {
                Ok(req) => handle(req),
                Err(e) => Response::Error(format!("bad request: {e}")),
            },
            Err(e) => Response::Error(format!("cannot read the request: {e}")),
        };
        let mut out = serde_json::to_string(&response).expect("responses serialise");
        out.push('\n');
        let _ = (&stream).write_all(out.as_bytes());
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn request_and_answer() {
            let dir = std::env::temp_dir().join(format!("paritas-ctl-{}", std::process::id()));
            let path = dir.join("control.sock");
            assert!(matches!(
                request(&path, &Request::Status),
                Err(ClientError::NotRunning)
            ));
            let server = Server::bind(&path).unwrap();
            assert!(Server::bind(&path).is_err(), "a second server is refused");
            let done = AtomicBool::new(false);
            thread::scope(|s| {
                s.spawn(|| {
                    server.run(&done, |req| match req {
                        Request::Stop { .. } => Response::Done("stopping".into()),
                        other => Response::Error(format!("{other:?}")),
                    })
                });
                assert_eq!(
                    request(&path, &Request::Stop { exit: false }).unwrap(),
                    Response::Done("stopping".into())
                );
                let replace = Request::Replace {
                    member: "disk2".into(),
                    disk: "/dev/x".into(),
                    force: true,
                };
                assert!(matches!(request(&path, &replace), Ok(Response::Error(_))));
                // A malformed request gets an error, not a hang.
                let mut raw = UnixStream::connect(&path).unwrap();
                raw.write_all(b"{nonsense\n").unwrap();
                let mut answer = String::new();
                BufReader::new(raw).read_line(&mut answer).unwrap();
                assert!(answer.contains("bad request"), "{answer}");
                done.store(true, Ordering::SeqCst);
            });
            drop(server);
            assert!(!path.exists(), "socket removed");
            // A stale socket file (no server) is replaced.
            drop(UnixListener::bind(&path).unwrap());
            assert!(path.exists());
            drop(Server::bind(&path).unwrap());
            let _ = std::fs::remove_dir(&dir);
        }
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format() {
        let r = Request::Replace {
            member: "Q".into(),
            disk: "/dev/sdf".into(),
            force: false,
        };
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(
            json,
            r#"{"request":"replace","member":"Q","disk":"/dev/sdf","force":false}"#
        );
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), r);
        assert_eq!(
            serde_json::to_string(&Request::Status).unwrap(),
            r#"{"request":"status"}"#
        );
        assert_eq!(
            serde_json::to_string(&Response::Done("ok".into())).unwrap(),
            r#"{"done":"ok"}"#
        );
    }
}
