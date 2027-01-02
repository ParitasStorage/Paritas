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
        /// Agreed that no parity disk is given: until one is added, a disk
        /// that fails takes its files with it.
        #[serde(default)]
        unprotected: bool,
    },
    /// Accept stale data disks (out of date: marked missing, but found) as
    /// they are, rebuild every parity row from the data, and start the
    /// array. What was written to them while missing is lost. Only while
    /// the array is stopped.
    Trust {
        /// The data disks, as status names them: "disk 2", "disk2".
        members: Vec<String>,
    },
    /// Add a disk to the stopped array as a new data disk (folded into
    /// parity in the background), or as a new parity disk if `parity`
    /// (computed in the background), then start the array. Refused while
    /// the array runs, and for disks that are not blank unless `erase` is
    /// set. A data disk larger than the smallest parity disk is used as far
    /// as that.
    AddDisk {
        /// The disk.
        disk: PathBuf,
        /// Erase it if it is not blank.
        #[serde(default)]
        erase: bool,
        /// Add it as a parity disk (the next row: Q after P).
        #[serde(default)]
        parity: bool,
        /// The array to add it to, by its name or UUID. The first one if left
        /// out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        array: Option<String>,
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
        /// For `schedule`: days between checks, 0 for none. As it was, if
        /// left out.
        #[serde(default)]
        every_days: Option<u32>,
        /// For `schedule`: the hours that scheduled checks keep to, such as
        /// `01:00-06:00`, or `any`. As they were, if left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hours: Option<String>,
        /// The array to check, by its name or UUID. The first one if left out.
        /// The schedule is for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        array: Option<String>,
    },
    /// Make a filesystem on a data disk's array device, which must have
    /// none, and mount it.
    Format {
        /// The data disk, by name: `disk2`.
        member: String,
        /// `xfs` (the default), `btrfs` or `ext4`.
        filesystem: Option<String>,
        /// Format it even if it holds data that is not known.
        #[serde(default)]
        erase: bool,
        /// Whether to encrypt it: as the other disks of its array if it is not
        /// said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypt: Option<bool>,
    },
    /// What is encrypted (see [`crate::crypt`]).
    Encryption,
    /// Choose the passphrase, or open the disks with it.
    ActOnEncryption {
        /// What to do.
        act: crate::crypt::Act,
    },
    /// The user shares (see [`crate::shares`]).
    Shares,
    /// Create a share, or change its settings, and mount it.
    SaveShare {
        /// Its settings.
        config: crate::shares::ShareConfig,
    },
    /// Remove a share: its folder on each disk, and its settings. Refused
    /// while it holds files, unless `delete_files`.
    RemoveShare {
        /// Its name.
        name: String,
        /// Delete its files too, on every disk.
        #[serde(default)]
        delete_files: bool,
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
    /// Where each user's own SMB share is (see
    /// [`crate::shares::SharesFile::user_shares`]).
    UserShares,
    /// The places files can be browsed (see [`crate::files`]).
    FileRoots,
    /// The entries of a folder.
    ListFiles {
        /// The place, as [`crate::files::FileRoot::place`].
        place: String,
        /// The folder, as a path in the place ("" for its top).
        #[serde(default)]
        path: String,
    },
    /// Make a folder.
    MakeFolder {
        /// The place.
        place: String,
        /// The folder to make it in.
        #[serde(default)]
        path: String,
        /// Its name.
        name: String,
    },
    /// Rename a file or folder, in its folder.
    RenameFile {
        /// The place.
        place: String,
        /// What to rename.
        path: String,
        /// The new name.
        name: String,
    },
    /// Start copying, moving or deleting, in the background.
    FileOp {
        /// What to do.
        op: crate::files::FileOp,
    },
    /// The copies, moves and deletions, going and finished.
    FileJobs,
    /// Cancel a copy, move or deletion.
    CancelFileJob {
        /// Its number.
        id: u64,
    },
    /// One of these requests about files, done with one user's rights only
    /// (see [`crate::acting`]): listing, reading, uploading, changing, and
    /// undoing what was done for them.
    FilesAs {
        /// The Paritas user.
        user: String,
        /// The request.
        ask: Box<Request>,
    },
    /// Open a file to read: answered with [`Response::Opened`] and the
    /// file itself, passed over the socket.
    OpenFile {
        /// The place.
        place: String,
        /// The file.
        path: String,
    },
    /// Start an upload: answered with [`Response::Opened`] and an empty,
    /// hidden file to fill, which [`Request::FinishUpload`] names.
    StartUpload {
        /// The place.
        place: String,
        /// The folder it goes in.
        #[serde(default)]
        path: String,
        /// Its name; it may hold folders (`photos/2024/a.jpg`), made if
        /// missing.
        name: String,
        /// Its size, to check there is room.
        #[serde(default)]
        bytes: u64,
    },
    /// Give an upload its name, once filled.
    FinishUpload {
        /// The place.
        place: String,
        /// The upload, as [`Response::Opened`] named it.
        temp: String,
        /// The name asked for, as given to [`Request::StartUpload`].
        name: String,
        /// What to do if the name is taken.
        #[serde(default)]
        conflict: crate::files::Conflict,
    },
    /// Remove an upload that did not finish.
    AbortUpload {
        /// The place.
        place: String,
        /// The upload.
        temp: String,
    },
    /// Add to an upload not finished: answered with [`Response::Opened`],
    /// the file open at its end and its size so far.
    ResumeUpload {
        /// The place.
        place: String,
        /// The upload, as [`Response::Opened`] named it.
        temp: String,
    },
    /// Undo a copy, move, deletion or rename, within ten minutes of it.
    UndoFileJob {
        /// Its number.
        id: u64,
    },
    /// The array's disks holding a file, or parts of a folder, of a share:
    /// answered with [`Response::FileRoots`].
    LocateFile {
        /// The place.
        place: String,
        /// The file or folder.
        path: String,
    },
    /// Open a zip of files and folders, made as it is read: answered with
    /// [`Response::Opened`] (its size unknown, 0).
    OpenZip {
        /// The place.
        place: String,
        /// What goes in it.
        items: Vec<String>,
    },
    /// Download a file from a URL into a folder, in the background.
    FetchUrl {
        /// The place.
        place: String,
        /// The folder.
        #[serde(default)]
        path: String,
        /// Where from: an `http://` or `https://` address.
        url: String,
        /// What to do if the name is taken.
        #[serde(default)]
        conflict: crate::files::Conflict,
    },
    /// Write a disk image (`.iso`, `.img`) onto a whole unassigned disk,
    /// in the background, replacing everything on it.
    WriteImage {
        /// The place.
        place: String,
        /// The image.
        path: String,
        /// The disk, as the disk list names it.
        disk: PathBuf,
        /// The disk's name again, as the person typed it, to confirm.
        confirm: String,
    },
    /// Mount an unassigned disk's filesystems, to browse them, at
    /// `/mnt/disks/<label>`.
    MountDisk {
        /// The disk, as the disk list names it.
        disk: PathBuf,
    },
    /// Unmount an unassigned disk's filesystems mounted to browse them.
    UnmountDisk {
        /// The disk.
        disk: PathBuf,
    },
    /// Gives each user an SMB share of their own, a folder named after them
    /// in share `share`, or none (`None`).
    SetUserShares {
        /// The share holding the users' folders.
        share: Option<String>,
    },
    /// The system's settings (see [`crate::system`]).
    System,
    /// Change the system's settings (on the Paritas OS only).
    SetSystem {
        /// The new settings, all of them.
        settings: crate::system::SystemSettings,
    },
    /// Keep the network change waiting to be confirmed (see
    /// [`crate::system`]).
    ConfirmNetwork,
    /// Undo the network change waiting to be confirmed, now.
    RevertNetwork,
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
    /// The web page's preferences kept on the server (see [`crate::prefs`]).
    WebPrefs,
    /// The USB stick the system boots from, and its backups (see
    /// [`crate::stick`]).
    Stick,
    /// Back up the stick's settings to the array now.
    BackupStick,
    /// Put the settings of a backup on the stick (see
    /// [`crate::stick::restore`]); they are used once the system restarts.
    RestoreStick {
        /// The backup, a tar archive, as the system sees it.
        path: PathBuf,
        /// Only these parts; all settings if none is named.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parts: Vec<crate::stick::Part>,
    },
    /// Sets how long disks stay idle before they spin down: for all disks
    /// if `disks` is empty (`minutes` must be given), else for each of
    /// `disks` (member names; `None`: as all disks). 0 for never.
    SetSpinDown {
        /// Member names ("disk 2", "parity 1").
        disks: Vec<String>,
        /// Minutes.
        minutes: Option<u32>,
    },
    /// Check a data disk's filesystem in the background, or repair it. The disk
    /// is unmounted meanwhile, and its files are not in the shares.
    CheckFilesystem {
        /// The data disk's name.
        member: String,
        /// Repair what is wrong, rather than only look.
        #[serde(default)]
        repair: bool,
        /// With `repair`, for XFS: throw away the changes in its log that
        /// cannot be put in effect.
        #[serde(default)]
        drop_log: bool,
    },
    /// Give a share another name: its folder on each disk, and its settings.
    RenameShare {
        /// Its name.
        name: String,
        /// The new one.
        to: String,
    },
    /// Put things in a share's recycle bin back where they were deleted.
    PutBackRecycled {
        /// The share.
        share: String,
        /// Their paths in the share, in its bin (`.recycle/films/a.mkv`).
        items: Vec<String>,
    },
    /// Delete everything in a share's recycle bin for good.
    EmptyRecycleBin {
        /// The share.
        share: String,
    },
    /// The files of the shares that are on several data disks: `find` looks
    /// for them, `clean` removes the second one where both are the same,
    /// `show` says what came of it.
    Doubles {
        /// Which.
        action: String,
    },
    /// Count what shares hold, in the background: the shares' status then
    /// has it. Reads every folder, and spins their disks up.
    MeasureShares {
        /// The shares; every one if empty.
        shares: Vec<String>,
    },
    /// Spins disks of the running array down now.
    SpinDownNow {
        /// Member names.
        disks: Vec<String>,
    },
    /// Where updating Paritas OS stands (see [`crate::update`]).
    Update,
    /// The releases published (GitHub's release list).
    UpdateReleases,
    /// Install a release in the background: a published version, or a
    /// release zip. It starts at the next restart.
    InstallUpdate {
        /// The version to download, as [`Request::UpdateReleases`] lists it.
        #[serde(default)]
        version: Option<String>,
        /// A release zip, as the system sees it.
        #[serde(default)]
        file: Option<PathBuf>,
        /// Install `file` even if it is not signed with the project's key
        /// (a modified system); never for a download.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_unsigned: bool,
    },
    /// Make the previous version, kept on the stick, the one that starts.
    RollBackUpdate,
    /// Replace the web page's preferences.
    SetWebPrefs {
        /// The new preferences.
        prefs: crate::prefs::WebPrefs,
    },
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
    /// Acknowledge a member disk's warning counts (reallocated and pending
    /// sectors, link errors) as they are now, so that they warn no more
    /// until they grow; or, with `undo`, forget that.
    AcknowledgeHealth {
        /// The member, by name.
        member: String,
        /// Forget the acknowledgement instead.
        #[serde(default)]
        undo: bool,
    },
    /// Take a member's data rebuilt from parity in doubt as checked (see
    /// [`crate::suspect`]).
    CheckedSuspect {
        /// The member, by name.
        member: String,
    },
    /// Use a disk as the cache (see [`crate::cache`]): partition and
    /// format it, which destroys what is on it, and mount it. Only while
    /// the array runs, and while there is no cache.
    SetCache {
        /// The disk.
        disk: PathBuf,
        /// `xfs` (the default), `btrfs` or `ext4`.
        #[serde(default)]
        filesystem: Option<String>,
        /// Erase it if it is not blank.
        #[serde(default)]
        erase: bool,
        /// A second disk, to mirror it on (see [`crate::mirror`]). The
        /// filesystem is Btrfs then.
        #[serde(default)]
        mirror: Option<PathBuf>,
        /// Whether to encrypt it: if an array is, unless said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypt: Option<bool>,
    },
    /// Mirror the cache on another disk, which is erased: one that is on one
    /// disk, or whose other disk is gone, or in place of one of the two.
    MirrorCache {
        /// The disk.
        disk: PathBuf,
        /// The disk it takes the place of, if both are there.
        #[serde(default)]
        instead: Option<PathBuf>,
        /// Erase it if it is not blank.
        #[serde(default)]
        erase: bool,
    },
    /// Stop using the cache: shares no longer see it, and it is unmounted.
    /// Its files stay on it. Refused while shares' files are on it, unless
    /// `force`.
    RemoveCache {
        /// Remove it even though shares' files are on it.
        #[serde(default)]
        force: bool,
    },
    /// Change the cache's settings; each one not given stays.
    SetCacheSettings {
        /// Bytes to keep free on it.
        #[serde(default)]
        min_free: Option<u64>,
        /// When the mover runs each day, `HH:MM`, or `off`.
        #[serde(default)]
        mover_at: Option<String>,
    },
    /// Start or stop the mover (see [`crate::cache::Mover`]).
    Mover {
        /// `start` or `stop`.
        action: String,
    },
    /// Move all the files off a data disk (see [`crate::empty`]).
    Empty {
        /// `plan` (what would be done, in the status), `start` (what was
        /// planned) or `stop` (the disk takes new files again).
        action: String,
        /// For `plan`: the disk, such as `disk3`.
        #[serde(default)]
        disk: Option<String>,
        /// For `plan`: the disks its files may go to; any if none is named.
        #[serde(default)]
        to: Vec<String>,
        /// For `plan`: how a disk is chosen for each file (`most-free`,
        /// `fill-up`, `least-used`); as its share does if not given.
        #[serde(default)]
        order: Option<String>,
        /// For `plan`, instead of a disk: the share whose files are to be
        /// brought into the array it belongs to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        share: Option<String>,
    },
    /// Take a data disk out of the array (see
    /// [`Array::take_out`](crate::runtime::Array::take_out)).
    TakeOut {
        /// The disk, such as `disk3`.
        disk: String,
        /// Even though it was not emptied: its files leave with it.
        #[serde(default)]
        with_files: bool,
    },
    /// Docker and its Compose projects (see [`crate::docker`]).
    Docker,
    /// Change Docker's settings.
    SetDocker {
        /// On or off; unchanged if `None`.
        #[serde(default)]
        enabled: Option<bool>,
        /// Where its data goes: `auto`, `usb` (the boot stick) or a data
        /// disk, `disk2` (see [`crate::docker::Location`]); unchanged if
        /// `None`.
        #[serde(default)]
        location: Option<String>,
        /// Whether newer images are looked for every day; unchanged if
        /// `None`.
        #[serde(default)]
        look_for_updates: Option<bool>,
    },
    /// Add a registry of images, or change one (see
    /// [`crate::docker_registries`]).
    SetRegistry {
        /// What is said of it.
        registry: crate::docker_registries::NewRegistry,
    },
    /// Forget a registry, and its login.
    RemoveRegistry {
        /// Its address.
        address: String,
    },
    /// Ask the registries now for newer images of the containers (see
    /// [`crate::docker_updates`]).
    LookForImages,
    /// A Compose project's file.
    ComposeFile {
        /// The project.
        name: String,
    },
    /// A Compose project's variables (its `.env`), as they were written.
    ProjectEnv {
        /// The project.
        name: String,
    },
    /// Add or change a Compose project.
    SaveProject {
        /// The project.
        name: String,
        /// Its Compose file.
        compose: String,
        /// The text of its `.env`; none if empty, unchanged if `None`.
        #[serde(default)]
        env: Option<String>,
        /// Whether it starts with Docker; unchanged (or yes, for a new
        /// one) if `None`.
        #[serde(default)]
        autostart: Option<bool>,
    },
    /// Take a Compose project down and remove it.
    RemoveProject {
        /// The project.
        name: String,
    },
    /// `up`, `down`, `restart`, `pull` or `update` a Compose project, in
    /// the background.
    ProjectAction {
        /// The project.
        name: String,
        /// What to do.
        action: String,
    },
    /// A Compose project's logs.
    ProjectLogs {
        /// The project.
        name: String,
        /// How many lines, from the end, of each container's.
        #[serde(default)]
        lines: Option<u32>,
    },
    /// Set how often each disk of the array tests itself (see
    /// [`crate::self_tests`]).
    SetSelfTests {
        /// The days between a disk's extended self-tests; 0 for none.
        every_days: u32,
    },
    /// Open a terminal running root's shell (see [`crate::console`]):
    /// answered with [`Response::Opened`] and its master side.
    OpenConsole {
        /// Its width, in characters.
        cols: u16,
        /// Its height, in lines.
        rows: u16,
    },
    /// The optional packages (see [`crate::packages`]).
    Packages,
    /// Install an optional package.
    InstallPackage {
        /// The package.
        name: String,
    },
    /// Remove an optional package.
    RemovePackage {
        /// The package.
        name: String,
    },
    /// How disks spin up (see [`crate::spinup`]).
    SpinUp,
    /// Change how disks spin up.
    SetSpinUp {
        /// All that is chosen.
        settings: crate::spinup::SpinUpSettings,
    },
    /// The arrays: those that are known and those on connected disks (see
    /// [`crate::arrays`]).
    Arrays,
    /// Let an array be served beside the others, or no longer, or name it.
    ActOnArray {
        /// `add`, `forget` or `rename`.
        action: String,
        /// Its UUID, or, if it is known, its name.
        array: String,
        /// Its new name.
        #[serde(default)]
        name: Option<String>,
    },
    /// The pools, and those on connected disks that are not known here (see
    /// [`crate::pools`]).
    Pools,
    /// Make a pool, or do something to one.
    ActOnPool {
        /// What it is called, or its UUID.
        pool: String,
        /// What is done.
        act: crate::pools::PoolAct,
    },
    /// Who may reach the server (see [`crate::allowlist`]).
    Allowlist,
    /// Change who may reach the server.
    SetAllowlist {
        /// All that is chosen.
        settings: crate::allowlist::AllowlistSettings,
    },
    /// The files in use, by whom and by what (see [`crate::open_files`]).
    OpenFiles,
    /// The deleted files that were found, and how far it is (see
    /// [`crate::undelete`]).
    Undelete {
        /// Those with these words in their paths.
        #[serde(default)]
        filter: String,
    },
    /// Look for deleted files, or bring them back.
    UndeleteAct {
        /// What.
        act: crate::undelete::Act,
    },
    /// The shares of other computers mounted here (see [`crate::remotes`]).
    Remotes,
    /// Keep one, new or changed, and mount it.
    SaveRemote {
        /// All its settings.
        share: crate::remotes::RemoteShare,
        /// What the one that is changed is called now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        was: Option<String>,
    },
    /// Connect, disconnect or forget one.
    ActOnRemote {
        /// Its name.
        name: String,
        /// What to do.
        action: crate::remotes::RemoteAction,
    },
    /// Wi-Fi (see [`crate::wifi`]).
    Wifi,
    /// Listen for networks, join one, or leave it.
    ActOnWifi {
        /// What to do.
        act: crate::wifi::WifiAct,
    },
    /// Tailscale (see [`crate::tailscale`]).
    Tailscale,
    /// Turn Tailscale on or off, or change what it does.
    SetTailscale {
        /// All its settings.
        settings: crate::tailscale::TailscaleSettings,
    },
    /// Log the server in to a Tailscale network: with a key, or in the
    /// browser, at the address [`Request::Tailscale`] then gives.
    TailscaleLogin {
        /// A key made for that in Tailscale's administration.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Take the server out of its Tailscale network.
    TailscaleLogout,
    /// The copies of other servers that are taken in (see
    /// [`crate::mirror_backup::receiving`]).
    MirrorReceiving,
    /// Take copies in, or not, or change where they are kept.
    SetMirrorReceiving {
        /// All that is chosen.
        settings: crate::mirror_backup::receiving::ReceivingSettings,
    },
    /// Invite a server to send its copies here: answered with
    /// [`Response::MirrorInvitation`].
    InviteMirror {
        /// What it is to be called here.
        label: String,
        /// The login of one that sent here before, whose place it takes: it
        /// can read what that one sent, with its key.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        again: Option<String>,
        /// Whether its old copies may be removed, once a month.
        #[serde(default)]
        removes: bool,
    },
    /// Say whether old copies of a server may be removed, once a month.
    LetMirrorRemove {
        /// Its login.
        name: String,
        /// Whether they may.
        removes: bool,
    },
    /// Much of a server's copies was removed: say that it was right, or bring
    /// it back.
    SettleMirror {
        /// Its login.
        name: String,
        /// Bring all back as it was before.
        bring_back: bool,
    },
    /// The copies of shares that are sent to other servers (see
    /// [`crate::mirror_backup::sending`]).
    MirrorSending,
    /// The key they are encrypted with, to be written down; made if there is
    /// none.
    MirrorKey,
    /// The key, typed in by someone who has it on paper.
    EnterMirrorKey {
        /// It.
        key: String,
    },
    /// Accept another server's invitation.
    AcceptMirror {
        /// Its text.
        invitation: String,
    },
    /// Send nothing more to a server, and forget it.
    ForgetMirror {
        /// The login there.
        name: String,
    },
    /// Send a share to a server on a schedule, or change that.
    SaveMirrorCopy {
        /// What, where to and when.
        copy: crate::mirror_backup::sending::Copy,
    },
    /// Send a share to a server no more.
    ForgetMirrorCopy {
        /// The share.
        share: String,
        /// The login there.
        to: String,
    },
    /// Send a share now.
    SendMirrorCopy {
        /// The share.
        share: String,
        /// The login there.
        to: String,
    },
    /// Get a version of a share back from a server, into a new folder.
    RestoreMirror {
        /// The login there.
        to: String,
        /// The version's name.
        version: String,
        /// The file or folder in the share; all of it if empty.
        #[serde(default)]
        path: String,
        /// The share here that the folder is made in.
        into: String,
    },
    /// The versions that a server has.
    MirrorVersions {
        /// Of this share only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        share: Option<String>,
        /// The login there.
        to: String,
    },
    /// Let a server send no more.
    EndMirror {
        /// Its login, as in [`Request::MirrorReceiving`]'s answer.
        name: String,
        /// Delete what it sent too.
        #[serde(default)]
        delete: bool,
    },
    /// Change the disk of a member that is in use for another, as large or
    /// larger, with the array protected meanwhile.
    ChangeDisk {
        /// The member: `disk2`, `P`.
        member: String,
        /// The new disk.
        disk: PathBuf,
        /// Erase it, if it is not blank.
        #[serde(default)]
        erase: bool,
    },
    /// End that before it is done: the old disk stays.
    CancelChange {
        /// In which array, by its name or UUID: needed only if a disk is being
        /// changed in several.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        array: Option<String>,
    },
    /// Erase a disk that is not in the array, which is blank after that, or
    /// the filesystem of a data disk, which can be formatted anew then.
    /// Everything on it is lost. Never a disk that is in use.
    Erase {
        /// `/dev/sdx`, or `disk2`.
        disk: String,
        /// That name again, as the person typed it, to confirm.
        confirm: String,
        /// The serial number of the disk as it was shown to them, if it has
        /// one: another disk may have the name by now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        serial: Option<String>,
    },
    /// Have a disk that is in no use become a copy of the boot stick, in the
    /// background: with the system and every setting, to start from in its
    /// place. Everything on it is lost.
    CopyStick {
        /// `/dev/sdx`.
        disk: PathBuf,
        /// That name again, as the person typed it, to confirm.
        confirm: String,
        /// The serial number of the disk as it was shown to them, as for
        /// [`Request::Erase`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        serial: Option<String>,
    },
    /// Have a data disk that is larger than what the array uses of it use
    /// the rest, as far as the smallest parity disk goes: made ready in the
    /// background, and used from the next start of the array on.
    Grow {
        /// The disk: `disk2`.
        member: String,
        /// End that instead: it stays as large as it is.
        #[serde(default)]
        cancel: bool,
    },
    /// The checksums of the files on the data disks (see [`crate::sums`]).
    Checksums,
    /// Have them compared, or change when they are.
    ChecksumsAct {
        /// `start`, `pause`, `resume`, `cancel`, `schedule`, `accept` or `mend`.
        action: String,
        /// The days between, for `schedule`; 0 for never.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_days: Option<u32>,
        /// The file, for `accept` and `mend`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// The snapshots of a share (see [`crate::snapshots`]).
    Snapshots {
        /// Its name.
        share: String,
    },
    /// Take one now, or remove one.
    SnapshotsAct {
        /// The share.
        share: String,
        /// `take` or `remove`.
        action: String,
        /// What to call it, for `take`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// The time of the one, for `remove`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time: Option<u64>,
    },
    /// The SAS cards (see [`crate::sas`]).
    Sas,
    /// Take the files of Broadcom's that are in a folder.
    TakeSasFiles {
        /// The folder: `/mnt/user/media/sas`.
        folder: String,
    },
    /// Forget one of them.
    RemoveSasFile {
        /// Its name.
        name: String,
    },
    /// Update a SAS card's firmware, with the array stopped.
    UpdateSasCard {
        /// Its PCI address.
        slot: String,
        /// The firmware, a file taken.
        firmware: String,
        /// Its boot BIOS too, another.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bios: Option<String>,
    },
    /// The UPS (see [`crate::ups`]).
    Ups,
    /// Watch a UPS, or not, or change when the server shuts down.
    SetUps {
        /// All its settings.
        settings: crate::ups::UpsSettings,
    },
    /// What the server was doing of late (see [`crate::history`]).
    History {
        /// How far back.
        range: crate::history::Range,
    },
    /// What each running container and virtual machine takes of the
    /// processor and the memory (see [`crate::usage`]).
    Usage,
    /// The connections to other computers (see [`crate::transfers`]).
    Transfers,
    /// Keep a connection.
    SaveConnection {
        /// It, without a password.
        connection: crate::transfers::Connection,
    },
    /// Forget a connection.
    ForgetConnection {
        /// Its name.
        name: String,
    },
    /// Make this server an SSH key of its own.
    MakeTransferKey,
    /// Ask a computer for its SSH host keys.
    IdentifyHost {
        /// The computer.
        host: String,
        /// Its port, if not 22.
        #[serde(default)]
        port: Option<u16>,
    },
    /// List a folder on another computer.
    ListRemote {
        /// The computer.
        remote: crate::transfers::Remote,
        /// The user's password there.
        #[serde(default)]
        password: Option<String>,
        /// The folder.
        path: String,
    },
    /// Copy files from or to another computer, in the background.
    StartTransfer {
        /// Which, and where.
        transfer: crate::transfers::Transfer,
    },
    /// The certificate gotten for the web page (see [`crate::acme`]).
    Acme,
    /// Get one, and renew it from then on.
    SetAcme {
        /// For what name, and how to show that it is the user's.
        settings: crate::acme::AcmeSettings,
    },
    /// Do not renew it any more.
    ForgetAcme,
    /// Keep a transfer to do on a schedule (see [`crate::plans`]).
    SavePlan {
        /// It.
        plan: crate::plans::Plan,
    },
    /// Forget one.
    ForgetPlan {
        /// Its name.
        name: String,
    },
    /// Do one now.
    RunPlan {
        /// Its name.
        name: String,
    },
    /// The virtual machines (see [`crate::vms`]).
    Vms,
    /// Turn virtual machines on or off, or choose their disks' data disk.
    SetVms {
        /// On or off; unchanged if `None`.
        #[serde(default)]
        enabled: Option<bool>,
        /// `auto` or a data disk, `disk2`; unchanged if `None`.
        #[serde(default)]
        location: Option<String>,
    },
    /// Make or change a virtual machine.
    SaveVm {
        /// What it is to be.
        spec: crate::vms::VmSpec,
        /// Whether it is a new one.
        new: bool,
    },
    /// Remove a virtual machine.
    RemoveVm {
        /// The machine.
        name: String,
        /// Its disk too.
        disk: bool,
    },
    /// Do one of [`crate::vms::ACTIONS`] to a virtual machine.
    VmAction {
        /// The machine.
        name: String,
        /// What to do.
        action: String,
    },
    /// The disc images in the shares, for a machine's CD drive.
    VmImages,
    /// Open a running machine's screen: answered with
    /// [`Response::Opened`] and a VNC connection.
    OpenVmScreen {
        /// The machine.
        name: String,
    },
    /// Every container, network and volume (see
    /// [`crate::docker_objects`]).
    DockerObjects,
    /// A container in detail.
    ContainerDetail {
        /// The container, by name or ID.
        name: String,
    },
    /// `start`, `stop`, `restart`, `kill`, `pause`, `unpause` or `remove`
    /// a container.
    ContainerAction {
        /// The container, by name or ID.
        name: String,
        /// What to do.
        action: String,
    },
    /// A container's log.
    ContainerLogs {
        /// The container, by name or ID.
        name: String,
        /// How many lines, from the end.
        #[serde(default)]
        lines: Option<u32>,
    },
    /// Make a Docker network.
    CreateNetwork {
        /// The network.
        network: crate::docker_objects::NewNetwork,
    },
    /// Remove a Docker network.
    RemoveNetwork {
        /// The network.
        name: String,
    },
    /// Make a Docker volume.
    CreateVolume {
        /// The volume.
        name: String,
    },
    /// Remove a Docker volume, and its files.
    RemoveVolume {
        /// The volume.
        name: String,
    },
    /// Every Docker image, and what they take.
    DockerImages,
    /// Remove a Docker image no container was made from.
    RemoveImage {
        /// Its ID.
        id: String,
    },
    /// Remove the Docker images no container uses.
    PruneImages {
        /// Those that still have a name too, not only those left by
        /// updates.
        #[serde(default)]
        all: bool,
    },
    /// Open a terminal running a shell in a container (see
    /// [`crate::console`]).
    OpenContainerConsole {
        /// The container.
        name: String,
        /// As the container's root, not its own user.
        #[serde(default)]
        root: bool,
        /// The terminal's width, in characters.
        cols: u16,
        /// Its height, in lines.
        rows: u16,
    },
}

impl Request {
    /// Whether it changes settings kept on the stick (refused while they
    /// are in a newer format: see [`crate::settings_format`]).
    pub fn changes_settings(&self) -> bool {
        matches!(
            self,
            Request::SaveShare { .. }
                | Request::RemoveShare { .. }
                | Request::SnapshotsAct { .. }
                | Request::AddUser { .. }
                | Request::SetPassword { .. }
                | Request::RemoveUser { .. }
                | Request::SetUserShares { .. }
                | Request::SetSystem { .. }
                | Request::ConfirmNetwork
                | Request::SetRootPassword { .. }
                | Request::SetSpinDown { .. }
                | Request::SetWebPrefs { .. }
                | Request::SetNotifySettings { .. }
                | Request::SetDocker { .. }
                | Request::SetRegistry { .. }
                | Request::RemoveRegistry { .. }
                | Request::SetCache { .. }
                | Request::MirrorCache { .. }
                | Request::RemoveCache { .. }
                | Request::SetCacheSettings { .. }
                | Request::SaveProject { .. }
                | Request::RemoveProject { .. }
                | Request::InstallPackage { .. }
                | Request::RemovePackage { .. }
                | Request::SetTailscale { .. }
                | Request::ActOnWifi { .. }
                | Request::SaveRemote { .. }
                | Request::ActOnRemote { .. }
                | Request::SetAllowlist { .. }
                | Request::ActOnArray { .. }
                | Request::ActOnPool { .. }
                | Request::SetSpinUp { .. }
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
                | Request::SaveConnection { .. }
                | Request::ForgetConnection { .. }
                | Request::MakeTransferKey
                | Request::SetAcme { .. }
                | Request::ForgetAcme
                | Request::SavePlan { .. }
                | Request::ForgetPlan { .. }
                | Request::SetVms { .. }
                | Request::SetSelfTests { .. }
                | Request::Empty { .. }
                | Request::TakeOut { .. }
                | Request::SaveVm { .. }
                | Request::RemoveVm { .. }
        )
    }

    /// Whether answering it changes nothing (on the disks or in the
    /// settings), so what was read from the disks can be reused.
    pub fn only_reads(&self) -> bool {
        if let Request::FilesAs { ask, .. } = self {
            return ask.only_reads();
        }
        matches!(
            self,
            Request::Status
                | Request::Pools
                | Request::Encryption
                | Request::Disks
                | Request::Shares
                | Request::Snapshots { .. }
                | Request::Doubles { .. }
                | Request::MeasureShares { .. }
                | Request::Users
                | Request::UserShares
                | Request::FileRoots
                | Request::ListFiles { .. }
                | Request::FileJobs
                | Request::LocateFile { .. }
                | Request::System
                | Request::Notifications
                | Request::NotifySettings
                | Request::WebPrefs
                | Request::Stick
                | Request::Update
                | Request::UpdateReleases
                | Request::DiskDetail { .. }
                | Request::Docker
                | Request::ComposeFile { .. }
                | Request::ProjectLogs { .. }
                | Request::DockerObjects
                | Request::DockerImages
                | Request::ContainerDetail { .. }
                | Request::ContainerLogs { .. }
                | Request::Packages
                | Request::Tailscale
                | Request::Wifi
                | Request::OpenFiles
                | Request::Undelete { .. }
                | Request::Remotes
                | Request::Allowlist
                | Request::SpinUp
                | Request::MirrorReceiving
                | Request::MirrorSending
                | Request::MirrorKey
                | Request::MirrorVersions { .. }
                | Request::Acme
                | Request::Transfers
                | Request::IdentifyHost { .. }
                | Request::ListRemote { .. }
                | Request::Vms
                | Request::VmImages
        )
    }
}

/// Files of the shares that are on several data disks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoublesInfo {
    /// Whether it is being looked now.
    pub running: bool,
    /// Whether those that are the same are removed.
    pub cleaning: bool,
    /// Whether every share was looked through.
    pub whole: bool,
    /// How many are alike, and still there twice.
    pub same: u64,
    /// How many differ.
    pub different: u64,
    /// How many were removed, and how much room that made.
    pub removed: u64,
    /// In bytes.
    pub freed: u64,
    /// The first of them, in words.
    pub files: Vec<String>,
}

/// A file opened by the server for the client.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    /// Its name: for a file to read, its own; for an upload, its path in
    /// the place until it is named.
    pub name: String,
    /// Its size, in bytes.
    pub bytes: u64,
    /// The file itself, passed over the socket rather than in the answer.
    #[serde(skip)]
    pub file: PassedFile,
}

/// An open file, as the system has them.
#[cfg(unix)]
pub type FileHandle = std::os::fd::OwnedFd;
/// An open file (passed only on Unix).
#[cfg(not(unix))]
pub type FileHandle = std::fs::File;

/// An open file passed over the control socket (`SCM_RIGHTS`).
#[derive(Clone, Debug, Default)]
pub struct PassedFile(pub Option<std::sync::Arc<FileHandle>>);

impl PartialEq for PassedFile {
    fn eq(&self, other: &PassedFile) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for PassedFile {}

impl PassedFile {
    /// Takes the file: the only holder gets it back as it is.
    pub fn take(self) -> Option<FileHandle> {
        let arc = self.0?;
        std::sync::Arc::try_unwrap(arc).ok()
    }
}

/// The server's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    /// The answer to [`Request::Status`].
    Status(Box<ArrayStatus>),
    /// The answer to [`Request::Disks`].
    Disks(Vec<DiskInfo>),
    /// The answer to [`Request::Encryption`].
    Encryption(crate::crypt::EncryptionInfo),
    /// The answer to [`crate::crypt::Act::Prepare`]: the recovery key.
    RecoveryKey(String),
    /// The answer to [`Request::Shares`].
    Shares(Vec<crate::shares::ShareStatus>),
    /// The answer to [`Request::Users`].
    Users(Vec<String>),
    /// The answer to [`Request::UserShares`]: the share holding each user's
    /// own folder, shared as theirs; `None` if users have no share of their
    /// own.
    UserShares(Option<String>),
    /// The answer to [`Request::FileRoots`].
    FileRoots(Vec<crate::files::FileRoot>),
    /// The answer to [`Request::ListFiles`].
    Files(Vec<crate::files::FileEntry>),
    /// The answer to [`Request::FileJobs`], newest first.
    FileJobs(Vec<crate::files::FileJob>),
    /// The answer to [`Request::OpenFile`] and [`Request::StartUpload`]:
    /// a file, passed over the socket beside this answer.
    Opened(Opened),
    /// The answer to [`Request::System`].
    System(crate::system::SystemInfo),
    /// The answer to [`Request::Notifications`].
    Notifications(crate::notify::NotificationList),
    /// The answer to [`Request::NotifySettings`].
    NotifySettings(crate::notify::NotifyInfo),
    /// The answer to [`Request::WebPrefs`] and [`Request::SetWebPrefs`].
    WebPrefs(crate::prefs::WebPrefs),
    /// The answer to [`Request::Stick`].
    Stick(crate::stick::StickStatus),
    /// The answer to [`Request::DiskDetail`].
    DiskDetail(DiskDetail),
    /// The answer to [`Request::Update`].
    Update(crate::update::UpdateStatus),
    /// The answer to [`Request::UpdateReleases`].
    Releases(Vec<crate::update::Release>),
    /// The answer to [`Request::Status`] while the server runs with the
    /// array stopped.
    Stopped(StoppedStatus),
    /// The answer to [`Request::Docker`].
    Docker(crate::docker::DockerInfo),
    /// The answer to [`Request::DockerObjects`].
    DockerObjects(crate::docker_objects::DockerObjects),
    /// Answers [`Request::DockerImages`].
    DockerImages(crate::docker_images::DockerImages),
    /// The answer to [`Request::Packages`].
    Packages(crate::packages::PackagesInfo),
    /// The answer to [`Request::Acme`].
    Acme(crate::acme::AcmeInfo),
    /// The answer to [`Request::Undelete`].
    Undelete(Box<crate::undelete::UndeletePage>),
    /// The answer to [`Request::OpenFiles`].
    OpenFiles(crate::open_files::OpenFiles),
    /// The answer to [`Request::Remotes`].
    Remotes(Box<crate::remotes::RemotesInfo>),
    /// The answer to [`Request::Doubles`].
    Doubles(DoublesInfo),
    /// The answer to [`Request::Wifi`].
    Wifi(Box<crate::wifi::WifiInfo>),
    /// The answer to [`crate::wifi::WifiAct::Scan`].
    WifiNetworks(Vec<crate::wifi::HeardNetwork>),
    /// The answer to [`Request::Tailscale`].
    Tailscale(Box<crate::tailscale::TailscaleInfo>),
    /// The answer to [`Request::SpinUp`].
    SpinUp(Box<crate::spinup::SpinUpInfo>),
    /// The answer to [`Request::Allowlist`].
    Allowlist(Box<crate::allowlist::AllowlistInfo>),
    /// The answer to [`Request::Pools`].
    Pools(Vec<crate::pools::PoolStatus>),
    /// The answer to [`Request::Arrays`].
    Arrays(Vec<crate::arrays::ArrayInfo>),
    /// The answer to [`Request::MirrorReceiving`].
    MirrorReceiving(crate::mirror_backup::receiving::ReceivingInfo),
    /// The answer to [`Request::InviteMirror`]: the text to carry over. It is
    /// told this once.
    MirrorInvitation(String),
    /// The answer to [`Request::MirrorSending`].
    MirrorSending(crate::mirror_backup::sending::SendingInfo),
    /// The answer to [`Request::MirrorKey`].
    MirrorKey(String),
    /// The answer to [`Request::MirrorVersions`], the newest first.
    MirrorVersions(Vec<crate::mirror_backup::sending::Version>),
    /// The answer to [`Request::Snapshots`].
    Snapshots(crate::snapshots::ShareSnapshots),
    /// The answer to [`Request::Checksums`].
    Checksums(Box<crate::sums::SumsInfo>),
    /// The answer to [`Request::Sas`].
    Sas(Box<crate::sas::SasInfo>),
    /// The answer to [`Request::Ups`].
    Ups(Box<crate::ups::UpsInfo>),
    /// The answer to [`Request::History`].
    History(Box<crate::history::HistoryInfo>),
    /// The answer to [`Request::Usage`].
    Usage(crate::usage::UsageInfo),
    /// The answer to [`Request::Transfers`].
    Transfers(crate::transfers::TransfersInfo),
    /// The answer to [`Request::IdentifyHost`].
    HostKeys(crate::transfers::HostKeys),
    /// The answer to [`Request::ListRemote`].
    RemoteFiles(Vec<crate::transfers::RemoteEntry>),
    /// The answer to [`Request::Vms`].
    Vms(Box<crate::vms::VmsInfo>),
    /// The answer to [`Request::VmImages`].
    VmImages(Vec<String>),
    /// The answer to [`Request::ContainerDetail`].
    ContainerDetail(Box<crate::docker_objects::ContainerDetail>),
    /// Text: a Compose file, or logs.
    Text(String),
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
    /// What that disk is, and how it is attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<DiskAbout>,
    /// Its health, as last read.
    pub health: Option<crate::health::DiskHealth>,
    /// Its health history, oldest first: kept per disk (by serial number),
    /// so it follows the disk.
    pub history: Vec<crate::health::HealthRecord>,
    /// Its temperatures in the last three days, or since the server started,
    /// with their times (Unix seconds), oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temperatures: Vec<(u64, i64)>,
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
    /// The days between each disk's scheduled self-tests; 0 for none.
    #[serde(default)]
    pub self_test_days: u32,
    /// The array's health in words, as every client shows it (see
    /// [`HealthSummary::of`]).
    #[serde(default)]
    pub summary: HealthSummary,
    /// What the array catches up on in the background, if anything: disks
    /// found again being brought up to date, or the resync after an
    /// unclean stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catching_up: Option<CatchUpStatus>,
    /// Minutes of idleness before a disk spins down, for disks without
    /// their own delay; 0 for never.
    #[serde(default)]
    pub spin_down_minutes: u32,
    /// Parity checks: the one in progress, the schedule and the history.
    #[serde(default)]
    pub parity_check: CheckInfo,
    /// The cache, if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<Box<crate::cache::CacheStatus>>,
    /// The data disk being emptied, planned to be, or emptied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emptying: Option<Box<crate::empty::EmptyStatus>>,
    /// The change of a member's disk, if one is under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changing: Option<ChangeStatus>,
    /// Data disks that are to use more of their disks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub growing: Vec<GrowStatus>,
    /// Data disks that could.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub room: Vec<RoomStatus>,
    /// What the array is called, where there are several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The other arrays that are served beside this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beside: Vec<ArrayStatus>,
}

/// A data disk that is to use more of its disk (see [`Request::Grow`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrowStatus {
    /// The disk, by name.
    pub member: String,
    /// Bytes made ready.
    pub done: u64,
    /// Bytes to make ready.
    pub total: u64,
    /// Its size then.
    pub bytes: u64,
    /// Whether it is larger at the next start of the array.
    pub ready: bool,
    /// About how long it takes yet, once that can be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_left: Option<u64>,
}

/// A data disk that could be larger than it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomStatus {
    /// The disk, by name.
    pub member: String,
    /// Its size then.
    pub bytes: u64,
}

/// The change of a member's disk, under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeStatus {
    /// The member, by name.
    pub member: String,
    /// The new disk.
    pub disk: PathBuf,
    /// Bytes copied.
    pub done: u64,
    /// Bytes to copy.
    pub total: u64,
    /// About how long it takes yet, once that can be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_left: Option<u64>,
}

/// What the array catches up on in the background.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatchUpStatus {
    /// `bringing back` or `resync`.
    pub what: String,
    /// The disks being brought back, by name (none for a resync).
    pub members: Vec<String>,
    /// Pieces done, and in total.
    pub done: u64,
    /// See `done`.
    pub total: u64,
    /// The same in words, as every client shows it.
    pub text: String,
}

/// The array's health in words: what the web page's banner and `paritas
/// status` say, so that they agree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthSummary {
    /// How it looks: `ok`, `busy` (rebuilding), `warn` or `crit`.
    pub tone: String,
    /// The headline: "Protected: can survive 2 more disk failures".
    pub title: String,
    /// What it means and what to do; may be empty.
    pub detail: String,
}

impl HealthSummary {
    /// The summary of `s`, its members' health readings included.
    pub fn of(s: &ArrayStatus) -> HealthSummary {
        let parts = (s.spare_redundancy, &s.members[..], &s.rebuilding[..]);
        let mut sum = HealthSummary::leaving(parts.0, parts.1, parts.2)
            .unwrap_or_else(|| HealthSummary::from_parts(parts.0, parts.1, parts.2));
        let locked: Vec<String> = s
            .devices
            .iter()
            .filter(|d| d.locked)
            .map(|d| d.name.clone())
            .collect();
        if !locked.is_empty() {
            let words = format!(
                "{} {} encrypted, and locked: what is on {} is there once the passphrase was given \
                 (Storage › Encryption, or paritas unlock).",
                crate::names::capitalise(&crate::names::list(&locked)),
                if locked.len() == 1 { "is" } else { "are" },
                if locked.len() == 1 { "it" } else { "them" },
            );
            if ["ok", "busy"].contains(&sum.tone.as_str()) {
                (sum.tone, sum.title) = ("warn".into(), "Locked".into());
            }
            sum.detail = format!("{words} {}", sum.detail).trim().to_owned();
        }
        if let Some(c) = &s.catching_up {
            if sum.tone == "ok" {
                sum.tone = "busy".into();
            }
            sum.detail = if sum.detail.is_empty() {
                format!("{}.", c.text)
            } else {
                format!("{}. {}", c.text, sum.detail)
            };
        }
        sum
    }

    /// While a disk is taken out of the array: how far it is. One that is
    /// missing is not to be replaced any more.
    fn leaving(
        spare_redundancy: Option<usize>,
        members: &[MemberStatus],
        rebuilding: &[String],
    ) -> Option<HealthSummary> {
        let m = members.iter().find(|m| m.state.ends_with("foldingout"))?;
        let rest: Vec<MemberStatus> = members
            .iter()
            .filter(|o| o.name != m.name)
            .cloned()
            .collect();
        let mut sum = HealthSummary::from_parts(spare_redundancy, &rest, rebuilding);
        let done = match (m.checkpoint, m.bytes) {
            (Some(c), b) if b > 0 => 100.0 * c as f64 / b as f64,
            _ => 0.0,
        };
        if sum.tone == "ok" {
            sum.tone = "busy".into();
        }
        sum.detail = format!(
            "{} is being taken out of the array ({done:.1}%). {}",
            crate::names::capitalise(&m.name),
            sum.detail
        )
        .trim()
        .to_string();
        Some(sum)
    }

    fn from_parts(
        spare_redundancy: Option<usize>,
        members: &[MemberStatus],
        rebuilding: &[String],
    ) -> HealthSummary {
        let cap = |t: &str| -> String {
            let mut c = t.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        };
        let list = |names: &[&str]| -> String {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            crate::names::list(&names)
        };
        let failures = |n: usize| {
            format!(
                "can survive {n} more disk failure{}",
                if n == 1 { "" } else { "s" }
            )
        };
        let rebuilding: Vec<&MemberStatus> = members
            .iter()
            .filter(|m| rebuilding.contains(&m.name))
            .collect();
        let until = if rebuilding.is_empty() {
            String::new()
        } else {
            let parts: Vec<String> = rebuilding
                .iter()
                .map(|m| {
                    let pct = match (m.checkpoint, m.bytes) {
                        (Some(c), b) if b > 0 => 100.0 * c as f64 / b as f64,
                        _ => 0.0,
                    };
                    format!("{} finishes rebuilding ({pct:.1}%)", m.name)
                })
                .collect();
            format!("Full protection returns when {}.", parts.join(" and "))
        };
        let missing: Vec<&str> = members
            .iter()
            .filter(|m| m.state.starts_with("missing"))
            .map(|m| m.name.as_str())
            .collect();
        let (one, it, is) = if missing.len() == 1 {
            (true, "it", "is")
        } else {
            (false, "them", "are")
        };
        let parity = members.iter().any(|m| m.name.starts_with("parity"));
        let mut sum = match spare_redundancy {
            None if !parity => HealthSummary {
                tone: "crit".into(),
                title: format!("{} {is} missing", cap(&list(&missing))),
                detail: format!(
                    "The array has no parity disk, so what {} cannot be read; the other disks \
                     are served. Put {it} back: {} used again as {}.",
                    if one { "it holds" } else { "they hold" },
                    if one { "it is" } else { "they are" },
                    if one { "it is" } else { "they are" }
                ),
            },
            Some(0) if !parity => HealthSummary {
                tone: "warn".into(),
                title: "Unprotected: there is no parity disk".into(),
                detail: "A disk that fails takes its files with it. Add a parity disk, at least \
                         as large as the largest data disk, to protect them."
                    .into(),
            },
            None => {
                let lost: Vec<&str> = missing
                    .iter()
                    .copied()
                    .filter(|n| !n.starts_with("parity"))
                    .collect();
                let built = members
                    .iter()
                    .any(|m| m.name.starts_with("parity") && m.state == "active");
                let names = cap(&list(&lost));
                let what = if lost.len() == 1 {
                    "what it holds"
                } else {
                    "what they hold"
                };
                if built {
                    HealthSummary {
                        tone: "crit".into(),
                        title: "Data unavailable: more disks are missing than parity can cover"
                            .into(),
                        detail: format!(
                            "{names} {is} missing, so {what} cannot be read; the other disks \
                             are served. Put {it} back: a disk that comes back is brought up \
                             to date. Replacing {it} instead would lose {what}."
                        ),
                    }
                } else {
                    HealthSummary {
                        tone: "crit".into(),
                        title: format!("{names} {is} missing before parity was built"),
                        detail: format!(
                            "Parity was still being built, so {what} cannot be rebuilt from \
                             it. Put {it} back: {} taken back as {}. On a new array {} may \
                             hold nothing yet.",
                            if one { "it is" } else { "they are" },
                            if one { "it is" } else { "they are" },
                            if one { "it" } else { "they" }
                        ),
                    }
                }
            }
            Some(0) => HealthSummary {
                tone: "warn".into(),
                title: "Unprotected".into(),
                detail: format!("Another disk failure loses data. {until}")
                    .trim()
                    .to_string(),
            },
            Some(n) if !missing.is_empty() => HealthSummary {
                tone: "warn".into(),
                title: format!("Degraded: {}", failures(n)),
                detail: format!(
                    "{} {is} missing; {} emulated from parity. Replace {it}, or put {it} back.",
                    cap(&list(&missing)),
                    if missing.iter().all(|n| n.starts_with("parity")) {
                        "the data disks are not affected, but parity is not kept up to date there"
                    } else {
                        "data disks are"
                    }
                ),
            },
            Some(n) if !rebuilding.is_empty() => HealthSummary {
                tone: "busy".into(),
                title: format!("Rebuilding: {}", failures(n)),
                detail: until,
            },
            Some(n) => HealthSummary {
                tone: "ok".into(),
                title: format!("Protected: {}", failures(n)),
                detail: String::new(),
            },
        };
        // A disk being added: parity covers the others already, but not yet
        // what is on this one.
        for m in members.iter().filter(|m| m.state == "foldingin") {
            if sum.tone == "ok" {
                sum.tone = "busy".into();
            }
            let done = match (m.checkpoint, m.bytes) {
                (Some(c), b) if b > 0 => 100.0 * c as f64 / b as f64,
                _ => 0.0,
            };
            sum.detail = format!(
                "{} {} is being added ({done:.1}%): its own files are not protected until that is \
                 done.",
                sum.detail,
                cap(&m.name)
            )
            .trim()
            .to_string();
        }
        // Bytes lost in a rebuild: said, whatever else is true.
        let lost: Vec<&str> = members
            .iter()
            .filter(|m| !m.lost.is_empty())
            .map(|m| m.name.as_str())
            .collect();
        if !lost.is_empty() {
            if sum.tone != "crit" {
                sum.tone = "warn".into();
            }
            let note = format!(
                "Some bytes of {} could not be rebuilt and are lost: files there read with an \
                 error until rewritten (paritas lost lists them).",
                list(&lost)
            );
            sum.detail = format!("{} {note}", sum.detail).trim().to_string();
        }
        // Disks whose health needs attention raise the tone, and are named.
        use crate::health::HealthState;
        let sick: Vec<&MemberStatus> = members
            .iter()
            .filter(|m| {
                m.health
                    .as_ref()
                    .is_some_and(|h| matches!(h.state, HealthState::Warning | HealthState::Failing))
            })
            .collect();
        if !sick.is_empty() {
            let rank = |t: &str| match t {
                "crit" => 3,
                "warn" => 2,
                "busy" => 1,
                _ => 0,
            };
            let failing = sick
                .iter()
                .any(|m| m.health.as_ref().unwrap().state == HealthState::Failing);
            let wanted = if failing { "crit" } else { "warn" };
            if rank(&sum.tone) < rank(wanted) {
                sum.tone = wanted.into();
            }
            for m in sick {
                let h = m.health.as_ref().unwrap();
                let note = format!(
                    "{} {}{}.",
                    cap(&m.name),
                    if h.state == HealthState::Failing {
                        "is failing"
                    } else {
                        "needs attention"
                    },
                    h.problems
                        .first()
                        .map(|p| format!(": {p}"))
                        .unwrap_or_default()
                );
                sum.detail = format!("{} {note}", sum.detail).trim().to_string();
            }
        }
        sum
    }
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
    /// Whether it is slowed down because the shares are busy: it then
    /// takes at most about a fifth of the disks' time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub slowed: bool,
    /// Seconds left at the check's recent speed: none while it waits or is
    /// paused, or before it has gone long enough to tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_left: Option<u64>,
    /// Days between scheduled checks; 0 for none.
    pub every_days: u32,
    /// When the next scheduled check starts (Unix seconds).
    pub next_due: Option<u64>,
    /// The hours that scheduled checks keep to, if not any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours: Option<crate::quiet::Quiet>,
    /// Whether the check in progress waits for them (`waiting_for` says so
    /// too): resumed, it goes on now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub out_of_hours: bool,
    /// Past checks, newest first (at most 20).
    pub history: Vec<crate::check::Record>,
}

impl CheckInfo {
    /// From the books.
    pub fn of(book: crate::check::Book) -> CheckInfo {
        let time = crate::quiet::time_of_day();
        CheckInfo {
            next_due: book.next_start(crate::check::now(), time),
            out_of_hours: book.waits_for_hours(time).is_some(),
            hours: book.hours,
            running: book.running,
            waiting: false,
            waiting_for: None,
            slowed: false,
            seconds_left: None,
            every_days: book.every_days,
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
    /// Why the array was not started at boot (a disk in use at the last
    /// stop was not found), until it is started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    /// Whether the array is being started.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starting: bool,
}

/// The error a server with the array stopped answers requests that need it
/// running with.
pub const ARRAY_STOPPED: &str = "the array is stopped: start it first (paritas start)";

/// The state of a member whose disk was found again and is being brought up
/// to date: still a missing one, but not one to replace.
pub const COMING_BACK: &str = "missingback";

/// One member's state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberStatus {
    /// Its name, such as `disk 2` or `parity P`.
    pub name: String,
    /// Its state: `active`, `missing`, `rebuilding`, …
    pub state: String,
    /// Its disk, if present.
    pub disk: Option<PathBuf>,
    /// What that disk is, and how it is attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<DiskAbout>,
    /// Size of its data region in bytes.
    pub bytes: u64,
    /// Progress of its operation in bytes, if it has one.
    pub checkpoint: Option<u64>,
    /// How fast its operation goes, in bytes a second, once it has gone long
    /// enough to tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_second: Option<u64>,
    /// Seconds its operation has left at that speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_left: Option<u64>,
    /// Read errors corrected since start.
    pub read_errors: u64,
    /// Failed writes retried since start (see
    /// [`MAX_WRITE_ERRORS`](crate::runtime::MAX_WRITE_ERRORS)).
    #[serde(default)]
    pub write_errors: u64,
    /// I/Os that took longer than [`SLOW_IO`](crate::runtime::SLOW_IO)
    /// since start.
    #[serde(default)]
    pub slow_io: SlowIoStatus,
    /// Byte ranges of its data region that could not be rebuilt and are
    /// lost: they read as errors until written (data disks only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lost: Vec<[u64; 2]>,
    /// Byte ranges of its data region rebuilt from parity in doubt, so
    /// possibly wrong, until checked (see [`crate::suspect`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suspect: Vec<[u64; 2]>,
    /// Why its operation is set aside, if it could not go on (see
    /// [`Array::set_aside`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_aside: Option<String>,
    /// Why it was taken out of the array, if it failed since the array
    /// started and is still missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// Its disk's health, as last read; `None` if not read yet.
    #[serde(default)]
    pub health: Option<crate::health::DiskHealth>,
    /// Spinning down, for a member whose disk is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spin: Option<crate::spindown::DiskSpin>,
}

/// What a disk says of itself, whether or not its health can be read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskAbout {
    /// Its model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Its serial number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// How it is attached, as in [`DiskInfo::transport`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// For a USB disk, its link's speed, as in [`DiskInfo::link_mbps`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_mbps: Option<u32>,
}

impl DiskAbout {
    /// The disk at `path`.
    pub fn of(path: &std::path::Path) -> DiskAbout {
        let (model, serial, transport, link_mbps) = crate::scan::describe(path);
        DiskAbout {
            model,
            serial,
            transport,
            link_mbps,
        }
    }

    /// How it is attached, in words: `SATA`, `USB 2 (480 Mbit/s, slow)`.
    pub fn connection(&self) -> Option<String> {
        Some(match (self.transport.as_deref()?, self.link_mbps) {
            ("usb", None) => "USB".into(),
            ("usb", Some(m)) if m >= 5000 => format!("USB 3 ({} Gbit/s)", f64::from(m) / 1000.0),
            ("usb", Some(m)) => {
                format!("USB {} ({m} Mbit/s, slow)", if m >= 480 { 2 } else { 1 })
            }
            ("sata", _) => "SATA".into(),
            ("sas", _) => "SAS".into(),
            ("nvme", _) => "NVMe".into(),
            ("mmc", _) => "eMMC or SD".into(),
            (other, _) => other.into(),
        })
    }
}

/// A member's slow I/Os.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlowIoStatus {
    /// How many.
    pub count: u64,
    /// The slowest, in milliseconds.
    pub worst_ms: u64,
    /// How many times it was slow for a while.
    #[serde(default)]
    pub times: u64,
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
    /// Whether there is data on it that is not known: no filesystem was
    /// found, and it is not empty.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unknown_data: bool,
    /// Whether it is encrypted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub encrypted: bool,
    /// Whether it is encrypted and not open: what is on it is not known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    /// Where it is mounted, if it is.
    #[serde(default)]
    pub mount_point: Option<PathBuf>,
    /// Space on its filesystem, if mounted.
    #[serde(default)]
    pub space: Option<crate::fs::Space>,
    /// Why it is not mounted, if mounting it failed.
    #[serde(default)]
    pub mount_error: Option<String>,
    /// The check or repair of its filesystem under way, or the last one since
    /// the array started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs_check: Option<crate::fscheck::FsCheck>,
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
    /// The data region it would hold as a member: what replacing a member
    /// needs (that member's size, with room for the partition table and
    /// metadata besides). `None` if it could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_bytes: Option<u64>,
    /// Its health, read when the list was made (a disk that spun down is
    /// not woken for it); `None` if not read, as for a disk in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<crate::health::DiskHealth>,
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
    /// A disk that was a member of this array, and whose place another disk
    /// has now.
    Replaced {
        /// The member it was, such as `disk 2`.
        member: String,
    },
    /// Filled in part, to take a member's place: the change of that
    /// member's disk was cut short, or goes on when the array starts.
    Filling {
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
    /// This one and those that are served beside it.
    pub fn all(&self) -> impl Iterator<Item = &ArrayStatus> {
        std::iter::once(self).chain(&self.beside)
    }

    /// The device of the data disk called `name`, in whichever array it is.
    pub fn device(&self, name: &str) -> Option<&DeviceStatus> {
        self.all().flat_map(|a| &a.devices).find(|d| d.name == name)
    }

    /// The state of `array`, served as `devices` (slot, block device).
    pub fn of(array: &Array, devices: &[(usize, PathBuf)]) -> ArrayStatus {
        let sb = array.superblock();
        let present: Vec<(Member, PathBuf)> = array.devices();
        let read_errors = array.read_errors();
        let write_errors = array.write_errors();
        let slow = array.slow_io();
        let lost = array.lost();
        let set_aside: std::collections::BTreeMap<Member, String> =
            array.set_aside().into_iter().collect();
        let failures = array.failures();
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
                per_second: None,
                seconds_left: None,
                read_errors: read_errors.get(&e.member).copied().unwrap_or(0),
                write_errors: write_errors.get(&e.member).copied().unwrap_or(0),
                slow_io: slow
                    .get(&e.member)
                    .map(|s| SlowIoStatus {
                        count: s.count,
                        worst_ms: s.worst_ms,
                        times: s.times,
                    })
                    .unwrap_or_default(),
                lost: match e.member {
                    Member::Data(s) => lost
                        .get(&s)
                        .map(|l| l.iter().map(|r| [r.start, r.end]).collect())
                        .unwrap_or_default(),
                    Member::Parity(_) => Vec::new(),
                },
                // Filled in by the server, which keeps them.
                suspect: Vec::new(),
                set_aside: set_aside.get(&e.member).cloned(),
                failed: e
                    .state
                    .is_missing()
                    .then(|| failures.get(&e.member).cloned())
                    .flatten(),
                health: None,
                spin: None,
                about: None,
            })
            .collect();
        let slots = array.data_slots();
        let devices = devices
            .iter()
            .filter_map(|(slot, path)| {
                let info = slots.iter().find(|i| i.slot == *slot && !i.leaving)?;
                Some(DeviceStatus {
                    name: member_name(Member::Data(*slot)),
                    path: path.clone(),
                    bytes: info.bytes,
                    emulated: !info.present,
                    filesystem: None,
                    unknown_data: false,
                    encrypted: false,
                    locked: false,
                    mount_point: None,
                    space: None,
                    mount_error: None,
                    fs_check: None,
                    pending: false,
                })
            })
            .collect();
        let mut status = ArrayStatus {
            name: None,
            beside: Vec::new(),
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
            // Filled in by the server, which keeps it.
            self_test_days: 0,
            summary: HealthSummary::default(),
            catching_up: None,
            spin_down_minutes: 0,
            parity_check: CheckInfo::default(),
            cache: None,
            emptying: None,
            changing: None,
            growing: Vec::new(),
            room: Vec::new(),
        };
        // After a crash without parity there is nothing to recompute.
        let alone = !status.members.iter().any(|m| m.name.starts_with("parity"));
        let catching_up = array
            .catching_up()
            .filter(|(what, ..)| !alone || *what != crate::runtime::CatchingUp::Resyncing);
        status.catching_up = catching_up.map(|(what, done, total)| {
            let pct = if total == 0 {
                0.0
            } else {
                100.0 * done as f64 / total as f64
            };
            match what {
                crate::runtime::CatchingUp::BringingBack => {
                    let members: Vec<String> = array
                        .returning_members()
                        .into_iter()
                        .map(member_name)
                        .collect();
                    let list = crate::names::list(&members);
                    let (is, its) = if members.len() == 1 {
                        ("is", "its")
                    } else {
                        ("are", "their")
                    };
                    for m in &mut status.members {
                        if m.state == "missing" && members.contains(&m.name) {
                            m.state = COMING_BACK.into();
                        }
                    }
                    CatchUpStatus {
                        what: "bringing back".into(),
                        text: if alone {
                            format!("{list} {is} back and being taken into use")
                        } else {
                            format!(
                                "{list} {is} back and being brought up to date ({pct:.1}%): \
                                 until then {its} data is read from parity"
                            )
                        },
                        members,
                        done,
                        total,
                    }
                }
                crate::runtime::CatchingUp::Resyncing => CatchUpStatus {
                    what: "resync".into(),
                    members: Vec::new(),
                    done,
                    total,
                    text: format!(
                        "Parity is being recomputed where writes were under way when the \
                         array last stopped ({pct:.1}%)"
                    ),
                },
            }
        });
        status.summary = HealthSummary::of(&status);
        status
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
pub use unix::{Server, request, request_with_file};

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

    /// Sends one request whose answer may come with a file (see
    /// [`Response::Opened`]), and returns the answer with the file put in.
    pub fn request_with_file(
        path: &Path,
        req: &Request,
    ) -> std::result::Result<Response, ClientError> {
        let failed = |what: &str, e: std::io::Error| {
            ClientError::Failed(format!("{}: {what}: {e}", path.display()))
        };
        let mut stream = match UnixStream::connect(path) {
            Ok(s) => s,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                return Err(ClientError::NotRunning);
            }
            Err(e) => return Err(failed("connect", e)),
        };
        let _ = stream.set_read_timeout(Some(CLIENT_TIMEOUT));
        let mut line = serde_json::to_string(req).expect("requests serialise");
        line.push('\n');
        stream
            .write_all(line.as_bytes())
            .map_err(|e| failed("send", e))?;
        let (mut bytes, file) = receive_with_file(&stream).map_err(|e| failed("receive", e))?;
        while !bytes.ends_with(b"\n") {
            let mut more = [0u8; 4096];
            let n = (&stream)
                .read(&mut more)
                .map_err(|e| failed("receive", e))?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&more[..n]);
        }
        let mut answer: Response = serde_json::from_slice(&bytes)
            .map_err(|e| ClientError::Failed(format!("{}: bad answer: {e}", path.display())))?;
        if let Response::Opened(o) = &mut answer {
            match file {
                Some(f) => o.file = PassedFile(Some(std::sync::Arc::new(f))),
                None => {
                    return Err(ClientError::Failed(
                        "the server passed no file with its answer".into(),
                    ));
                }
            }
        }
        Ok(answer)
    }

    /// Reads what arrives first on `stream`, and a file passed with it.
    #[cfg(target_os = "linux")]
    fn receive_with_file(
        stream: &UnixStream,
    ) -> std::io::Result<(Vec<u8>, Option<std::os::fd::OwnedFd>)> {
        use std::os::fd::{AsRawFd, FromRawFd};
        let mut buf = vec![0u8; 64 << 10];
        // Room for one descriptor's control message, aligned.
        let mut control = [0u64; 8];
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        // SAFETY: zeroed msghdr is valid; its pointers are set to live
        // buffers below.
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = std::mem::size_of_val(&control) as _;
        // SAFETY: msg describes buffers that outlive the call.
        let n = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        buf.truncate(n as usize);
        let mut file = None;
        // SAFETY: walking the control messages the kernel wrote into msg.
        unsafe {
            let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
            while !cmsg.is_null() {
                if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                    let fd = std::ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast::<libc::c_int>());
                    file = Some(std::os::fd::OwnedFd::from_raw_fd(fd));
                }
                cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
            }
        }
        Ok((buf, file))
    }

    #[cfg(not(target_os = "linux"))]
    fn receive_with_file(
        stream: &UnixStream,
    ) -> std::io::Result<(Vec<u8>, Option<std::os::fd::OwnedFd>)> {
        let mut buf = vec![0u8; 64 << 10];
        let n = (&*stream).read(&mut buf)?;
        buf.truncate(n);
        Ok((buf, None))
    }

    /// Writes `bytes` to `stream`, passing `file` with them.
    #[cfg(target_os = "linux")]
    fn send_with_file(
        stream: &UnixStream,
        bytes: &[u8],
        file: &std::os::fd::OwnedFd,
    ) -> std::io::Result<usize> {
        use std::os::fd::AsRawFd;
        let mut control = [0u64; 8];
        let mut iov = libc::iovec {
            iov_base: bytes.as_ptr() as *mut libc::c_void,
            iov_len: bytes.len(),
        };
        // SAFETY: zeroed msghdr is valid; its pointers are set to live
        // buffers below.
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        // SAFETY: CMSG_SPACE only computes a size.
        msg.msg_controllen =
            unsafe { libc::CMSG_SPACE(std::mem::size_of::<libc::c_int>() as u32) } as _;
        // SAFETY: the control buffer is big enough for one descriptor.
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<libc::c_int>() as u32) as _;
            std::ptr::write_unaligned(
                libc::CMSG_DATA(cmsg).cast::<libc::c_int>(),
                file.as_raw_fd(),
            );
        }
        // SAFETY: msg describes buffers that outlive the call.
        let n = unsafe { libc::sendmsg(stream.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) };
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(n as usize)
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
            // A folder made for the socket is root's only; one that was
            // there (such as /tmp, for a test) is left as it is.
            if let Some(dir) = path
                .parent()
                .filter(|d| !d.as_os_str().is_empty() && !d.exists())
            {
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
        #[cfg(target_os = "linux")]
        if let Response::Opened(Opened {
            file: PassedFile(Some(file)),
            ..
        }) = &response
        {
            // The file goes with the first bytes; the rest follow.
            if let Ok(n) = send_with_file(&stream, out.as_bytes(), file) {
                let _ = (&stream).write_all(&out.as_bytes()[n..]);
            }
            return;
        }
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
    fn health_names_a_disk_being_added() {
        let mut new = member("disk 4", "foldingin");
        (new.checkpoint, new.bytes) = (Some(25), 100);
        let members = [member("disk 1", "active"), new];
        let sum = HealthSummary::from_parts(Some(1), &members, &[]);
        assert_eq!(sum.tone, "busy");
        assert_eq!(sum.title, "Protected: can survive 1 more disk failure");
        assert_eq!(
            sum.detail,
            "Disk 4 is being added (25.0%): its own files are not protected until that is done."
        );
    }

    fn member(name: &str, state: &str) -> MemberStatus {
        MemberStatus {
            name: name.into(),
            state: state.into(),
            disk: None,
            bytes: 1000,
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
            about: None,
        }
    }

    #[test]
    fn health_in_words() {
        let all = |m: &[(&str, &str)]| m.iter().map(|(n, s)| member(n, s)).collect::<Vec<_>>();
        let ok = HealthSummary::from_parts(
            Some(2),
            &all(&[
                ("disk 1", "active"),
                ("parity P", "active"),
                ("parity Q", "active"),
            ]),
            &[],
        );
        assert_eq!(
            (ok.tone.as_str(), ok.title.as_str()),
            ("ok", "Protected: can survive 2 more disk failures")
        );
        let degraded = HealthSummary::from_parts(
            Some(1),
            &all(&[
                ("disk 1", "missing"),
                ("parity P", "active"),
                ("parity Q", "active"),
            ]),
            &[],
        );
        assert_eq!(degraded.title, "Degraded: can survive 1 more disk failure");
        assert!(
            degraded
                .detail
                .starts_with("Disk 1 is missing; data disks are emulated"),
            "{}",
            degraded.detail
        );
        // Lost before parity was built: what to do, not "data lost".
        let new = HealthSummary::from_parts(
            None,
            &all(&[
                ("disk 1", "missing"),
                ("disk 2", "active"),
                ("parity P", "rebuilding"),
            ]),
            &[],
        );
        assert_eq!(new.tone, "crit");
        assert_eq!(new.title, "Disk 1 is missing before parity was built");
        assert!(new.detail.contains("Put it back"), "{}", new.detail);
        let lost = HealthSummary::from_parts(
            None,
            &all(&[
                ("disk 1", "missing"),
                ("disk 2", "missing"),
                ("parity P", "active"),
            ]),
            &[],
        );
        assert!(lost.title.starts_with("Data unavailable"), "{}", lost.title);
        assert!(
            lost.detail.starts_with("Disks 1 and 2 are missing"),
            "{}",
            lost.detail
        );
        let mut rebuilding = all(&[("disk 1", "rebuilding"), ("parity P", "active")]);
        rebuilding[0].checkpoint = Some(250);
        let r = HealthSummary::from_parts(Some(0), &rebuilding, &["disk 1".into()]);
        assert_eq!(r.title, "Unprotected");
        assert!(
            r.detail.contains("disk 1 finishes rebuilding (25.0%)"),
            "{}",
            r.detail
        );
        let mut gone = all(&[("disk 1", "active"), ("parity P", "active")]);
        gone[0].lost = vec![[0, 512]];
        let g = HealthSummary::from_parts(Some(1), &gone, &[]);
        assert_eq!(g.tone, "warn");
        assert!(
            g.detail
                .contains("Some bytes of disk 1 could not be rebuilt"),
            "{}",
            g.detail
        );
    }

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

#[cfg(test)]
mod about_tests {
    use super::DiskAbout;

    #[test]
    fn connections() {
        let of = |transport: &str, link_mbps| {
            DiskAbout {
                transport: Some(transport.into()),
                link_mbps,
                ..DiskAbout::default()
            }
            .connection()
            .unwrap()
        };
        assert_eq!(of("sata", None), "SATA");
        assert_eq!(of("usb", Some(480)), "USB 2 (480 Mbit/s, slow)");
        assert_eq!(of("usb", Some(5000)), "USB 3 (5 Gbit/s)");
        assert_eq!(DiskAbout::default().connection(), None);
    }
}
