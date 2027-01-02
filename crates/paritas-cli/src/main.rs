//! `paritas`: create, inspect and manage Paritas arrays.
//!
//! Commands that start an array work on the disks directly. While
//! `paritas serve` runs, `status`, `replace` and `stop` go through its
//! control socket instead (see `paritasd::control`).

mod alerts;
mod arrays;
mod cache;
mod containers;
mod empty;
mod encryption;
mod erase;
mod machines;
mod mirror;
mod pools;
mod remote;
mod sas;
mod sums;
mod undelete;
mod ups;
mod wifi;

use clap::{Parser, Subcommand};
use paritas_core::engine::ops::CheckPolicy;
use paritas_core::engine::plan::WriteMode;
use paritas_core::format::Uuid;
use paritas_core::format::superblock::{CopyStatus, MemberState, Superblock};
use paritas_core::recovery::Member;
use paritasd::array::{CreateSpec, check_replacement_disk, inspect, is_blank};
use paritasd::control::{ArrayStatus, DEFAULT_SOCKET, Request, Response};
use paritasd::device::BlockDevice;
use paritasd::names::{member_name, parse_member, state_name};
use paritasd::runtime::{Array, StartOptions};
use paritasd::scan::{Probe, candidates, probe, probe_all};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The version, and whether this build trusts a test release key.
const VERSION: &str = if paritasd::update::TEST_RELEASE_KEY.is_some() {
    concat!(
        env!("CARGO_PKG_VERSION"),
        " (a test build: it also takes releases signed with a test key)"
    )
} else {
    env!("CARGO_PKG_VERSION")
};

#[derive(Parser)]
#[command(
    name = "paritas",
    version = VERSION,
    about = "Create and inspect Paritas parity arrays"
)]
struct Cli {
    /// The control socket of `paritas serve`.
    #[arg(long, global = true, default_value = DEFAULT_SOCKET)]
    socket: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum UserCommand {
    /// List the users.
    List,
    /// Add a user who may use the shares over SMB. Asks for their password
    /// twice, or reads one line from standard input with --stdin.
    Add {
        /// Their name: a lower-case letter, then lower-case letters, digits,
        /// '_' or '-'.
        name: String,
        /// Read the password from standard input.
        #[arg(long)]
        stdin: bool,
    },
    /// Change a user's password.
    Password {
        /// Their name.
        name: String,
        /// Read the password from standard input.
        #[arg(long)]
        stdin: bool,
    },
    /// Remove a user (their files stay), and take them off the shares.
    Remove {
        /// Their name.
        name: String,
    },
    /// Show or change whether each user has an SMB share of their own: a
    /// folder named after them in one share, shared under their name to
    /// them only. Off unless set.
    Shares {
        /// The share to hold the users' folders.
        #[arg(long = "in", value_name = "SHARE", conflicts_with = "off")]
        share: Option<String>,
        /// Users have no share of their own (their folders and files stay).
        #[arg(long)]
        off: bool,
    },
    /// Show who may log in to the web page with a name of their own, or let a
    /// user do so. The password is the web page's, not the one for SMB; it is
    /// asked for if they have none yet.
    Web {
        /// Their name (one of `paritas user list`); without it, everyone with
        /// such a login is shown.
        #[arg(requires = "what")]
        name: Option<String>,
        /// What they may do: `administrator` everything, `viewer` see how the
        /// server is and change nothing, `user` use the files of the shares
        /// they may use over SMB, and nothing else.
        #[arg(long, group = "what", requires = "name")]
        role: Option<String>,
        /// Take their login away (they stay a user of the shares).
        #[arg(long, group = "what", requires = "name")]
        off: bool,
        /// Set a new password, which ends their two-step login too.
        #[arg(long, requires = "role")]
        new_password: bool,
        /// Read the new password from standard input.
        #[arg(long, requires = "role")]
        stdin: bool,
        /// The web page's password file, which the logins are kept beside.
        #[arg(long, default_value = paritas_web::auth::DEFAULT_PASSWORD_FILE)]
        password_file: PathBuf,
    },
}

#[derive(Subcommand)]
enum SystemCommand {
    /// Show the system's settings, network interfaces and state.
    Show,
    /// Change the system's settings (those not given are kept).
    Set {
        /// The host name: letters, digits and '-' (its network name is
        /// <name>.local).
        #[arg(long)]
        hostname: Option<String>,
        /// The time zone, such as Europe/London or UTC.
        #[arg(long)]
        timezone: Option<String>,
        /// The time servers its clock is set by: names or addresses, comma or
        /// space separated, or "default" for the usual ones.
        #[arg(long, value_name = "SERVERS")]
        time_servers: Option<String>,
        /// Options for the kernel, for hardware that needs them, such as
        /// "usb-storage.quirks=152d:0578:u", or "none". Used from the next
        /// start on; if the system does not come up with them, the start after
        /// that leaves them out.
        #[arg(long, value_name = "OPTIONS", allow_hyphen_values = true)]
        kernel_options: Option<String>,
        /// Get an address by DHCP on every wired interface (the default).
        #[arg(long, conflicts_with_all = ["address", "interface", "gateway", "dns"])]
        dhcp: bool,
        /// A fixed address with its prefix length, such as 192.168.1.10/24,
        /// on --interface (other interfaces keep DHCP).
        #[arg(long, requires = "interface")]
        address: Option<String>,
        /// The interface for --address, such as enp2s0.
        #[arg(long, requires = "address")]
        interface: Option<String>,
        /// The default gateway, with --address.
        #[arg(long, requires = "address")]
        gateway: Option<String>,
        /// DNS servers, comma-separated, with --address.
        #[arg(long, requires = "address", value_delimiter = ',')]
        dns: Option<Vec<String>>,
        /// A VLAN (802.1Q) the server is on, over one of its interfaces:
        /// enp2s0.20 (with no address of its own there: for machines and
        /// containers), enp2s0.20=dhcp, or
        /// enp2s0.20=192.168.20.5/24[,gateway=ADDRESS][,dns=ADDRESS].
        /// Repeat for more: those given replace the ones there were. "none"
        /// removes them all.
        #[arg(long, value_name = "VLAN")]
        vlan: Vec<String>,
        /// Public keys that may log in as root over SSH: a file in
        /// authorized_keys form ("-" for standard input; an empty file
        /// removes them all).
        #[arg(long)]
        ssh_keys: Option<PathBuf>,
    },
    /// Set root's password, for logging in on the console. Asks twice, or
    /// reads one line from standard input with --stdin.
    RootPassword {
        /// Read the password from standard input.
        #[arg(long)]
        stdin: bool,
    },
    /// Keep a network change made with `set` (or from the web page): until
    /// then it is undone after two minutes, at the server's next start, or
    /// at the next boot.
    ConfirmNetwork,
    /// Undo a network change not yet confirmed, now.
    RevertNetwork,
    /// Show the USB stick the system starts from: read-only or not, I/O
    /// errors, space, and the backups of its settings on the array.
    Stick,
    /// Make another USB drive a copy of the one the system starts from, with
    /// every setting, while the system runs: for a new or a larger one.
    CopyStick {
        /// The new drive: /dev/sdx. Everything on it is lost.
        disk: String,
        /// Its name again, instead of being asked for it.
        #[arg(long, value_name = "NAME")]
        confirm: Option<String>,
    },
    /// List the logs kept on the stick from earlier boots (and this one's
    /// warnings so far), or print one: by its name, or `last`, the newest.
    Logs {
        /// The log to print.
        log: Option<String>,
    },
    /// Make the diagnostics report to attach to an issue on GitHub:
    /// versions, hardware, the array, settings and the recent logs, with
    /// personal and sensitive details (names, addresses, serial numbers,
    /// file names, passwords) taken out. Read it through before posting it.
    Diagnostics {
        /// Write it to FILE instead of standard output.
        #[arg(long, value_name = "FILE")]
        to: Option<PathBuf>,
        /// A word to take out too, wherever it appears, such as a name; may
        /// be given several times.
        #[arg(long, value_name = "WORD")]
        hide: Vec<String>,
    },
    /// Back up the stick's settings (its config folder) to the array now,
    /// as paritas serve does daily when they changed; or, with --to,
    /// write a backup to a file (a tar archive) instead.
    Backup {
        /// The file to write ("-" for standard output).
        #[arg(long, value_name = "FILE")]
        to: Option<PathBuf>,
    },
    /// Put a backup's settings on the stick, replacing every setting on
    /// it: the newest backup on the array, or FILE (one made by `backup`
    /// or downloaded from the web page). Used once the system restarts.
    Restore {
        /// The backup (a tar archive); the newest on the array if not given.
        file: Option<PathBuf>,
        /// Restore only these parts, comma-separated: shares (not the cache),
        /// users, notifications, apps (Docker projects, machines, packages),
        /// web (the page's password and preferences), system (name, time,
        /// network, SSH keys, root's password).
        #[arg(long, value_name = "PARTS", value_delimiter = ',')]
        only: Vec<String>,
        /// Do not ask to confirm.
        #[arg(long)]
        yes: bool,
    },
    /// Update Paritas OS: show the version running, the one kept to start
    /// instead, and the releases published; or install one (see `install`).
    Update {
        #[command(subcommand)]
        action: Option<UpdateCommand>,
    },
}

#[derive(Subcommand)]
enum UpdateCommand {
    /// Download a release and put it on the stick, keeping the version
    /// running to start instead; it starts at the next restart. The newest
    /// release if no version or file is given, but never a test release.
    Install {
        /// The version, as `paritas system update` lists it.
        version: Option<String>,
        /// A release zip (paritas-<version>.zip) downloaded by hand.
        #[arg(long, conflicts_with = "version")]
        file: Option<PathBuf>,
        /// Install the file even if it is not signed with the project's
        /// key: a modified system, from a source you trust yourself.
        #[arg(long, requires = "file")]
        allow_unsigned: bool,
        /// Restart once it is installed.
        #[arg(long)]
        restart: bool,
    },
    /// Make the previous version, kept on the stick, the one that starts.
    Rollback,
}

// Made once, from the command line.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum ShareCommand {
    /// List the shares, with their settings and the disks holding them.
    List,
    /// Look for files that are on several data disks, as a power cut while
    /// the mover ran could leave them before 0.9.13.
    Doubles {
        /// Remove the second one where both are the same to the last byte.
        #[arg(long)]
        clean: bool,
    },
    /// Count what shares hold, in all and on each disk, and wait for it.
    /// Every folder is looked at: it can take minutes, and spins disks up.
    Size {
        /// The shares; every one if none is named.
        names: Vec<String>,
    },
    /// Bring a share's files into the array or the pool it belongs to, from the disks of
    /// another: shows what would be moved, and `paritas empty start` does it.
    Gather {
        /// The share's name.
        name: String,
    },
    /// Create a share, or change its settings (those not given are kept).
    #[command(alias = "create")]
    Set {
        /// The share's name: letters, digits, spaces, '.', '-' and '_'.
        name: String,
        /// How a disk is chosen for each new file or folder: most-free,
        /// fill-up (in disk order) or least-used (the smallest part used).
        #[arg(long, value_parser = paritasd::shares::Allocation::NAMES)]
        allocation: Option<String>,
        /// Put new files and folders only on disks where their folder
        /// already is (yes or no).
        #[arg(long, value_parser = clap::builder::BoolishValueParser::new(), value_name = "yes|no")]
        keep_together: Option<bool>,
        /// Leave this much free on each disk (such as 10G): a disk with less
        /// is not chosen for new files.
        #[arg(long, value_name = "SIZE")]
        min_free: Option<String>,
        /// The disks it may use, such as 1,2,4, or "all".
        #[arg(long, value_name = "LIST")]
        disks: Option<String>,
        /// The array it belongs to, by name or UUID, where there are several
        /// (paritas array): new files go to that one's disks only.
        #[arg(long, value_name = "ARRAY")]
        array: Option<String>,
        /// The pool it belongs to instead (paritas pool), or "none": back to an
        /// array.
        #[arg(long, value_name = "POOL|none", conflicts_with = "array")]
        pool: Option<String>,
        /// What it does with the cache: no (new files go to the data
        /// disks), yes (to the cache first, moved to the array by the
        /// mover), only (to the cache, and kept there) or prefer (kept on
        /// the cache, and its files on the data disks brought over).
        #[arg(long, value_parser = paritasd::cache::CacheMode::NAMES)]
        cache: Option<String>,
        /// Share it over SMB: off, public (anyone reads and writes), secure
        /// (anyone reads, --smb-write users write) or private (only
        /// --smb-read and --smb-write users).
        #[arg(long, value_parser = paritasd::exports::SmbSecurity::NAMES)]
        smb: Option<String>,
        /// Leave it out of the shares clients browse (yes or no).
        #[arg(long, value_parser = clap::builder::BoolishValueParser::new(), value_name = "yes|no")]
        smb_hidden: Option<bool>,
        /// Users who may read it over SMB, such as alice,bob ("" for none).
        #[arg(long, value_name = "USERS")]
        smb_read: Option<String>,
        /// Users who may write to it over SMB ("" for none).
        #[arg(long, value_name = "USERS")]
        smb_write: Option<String>,
        /// How many snapshots are kept by themselves: hourly=24,daily=7,
        /// weekly=4,monthly=6 (any of them), or off. Needs XFS or Btrfs.
        #[arg(long, value_name = "KIND=NUMBER,…")]
        snapshots: Option<String>,
        /// Keep what is deleted over SMB in the share's recycle bin for this
        /// many days (at most 365), or "off": deleted at once.
        #[arg(long, value_name = "DAYS")]
        recycle: Option<String>,
        /// Offer it to Macs for their Time Machine backups: "on", the most
        /// room for them in GiB, or "off". For a secure or private share.
        #[arg(long, value_name = "GIB")]
        time_machine: Option<String>,
        /// Share it over NFS with these clients, such as 192.168.1.0/24 (space
        /// or comma separated), or "off".
        #[arg(long, value_name = "HOSTS")]
        nfs: Option<String>,
        /// NFS clients only read (yes or no).
        #[arg(long, value_parser = clap::builder::BoolishValueParser::new(), value_name = "yes|no")]
        nfs_read_only: Option<bool>,
    },
    /// Give a share another name. Whoever uses it is cut off, and opens it by
    /// its new name.
    Rename {
        /// Its name.
        name: String,
        /// The new one.
        to: String,
    },
    /// A share's snapshots: how it was at earlier times (see set
    /// --snapshots). They are in /mnt/snapshots, read-only.
    Snapshots {
        /// Its name.
        name: String,
        /// Take one now, called this: it stays until it is removed.
        #[arg(long, value_name = "LABEL", num_args = 0..=1, default_missing_value = "")]
        take: Option<String>,
        /// Remove one, named by its number in the list.
        #[arg(long, value_name = "NUMBER", conflicts_with = "take")]
        remove: Option<usize>,
    },
    /// A share's recycle bin: what was deleted over SMB, if it is kept (see
    /// set --recycle). It is the folder .recycle at the top of the share.
    Bin {
        /// The share's name.
        name: String,
        /// Put these back where they were: paths in the share, such as
        /// .recycle/films/a.mkv.
        #[arg(long, value_name = "PATH", num_args = 1.., conflicts_with = "empty")]
        restore: Vec<String>,
        /// Delete all of it for good.
        #[arg(long)]
        empty: bool,
    },
    /// Remove an empty share: its folder on each disk, and its settings.
    Remove {
        /// The share's name.
        name: String,
        /// Delete its files too, on every disk: they cannot be got back.
        #[arg(long)]
        delete_files: bool,
    },
}

#[derive(Subcommand)]
enum Command {
    /// List member disks found on this system (or on the named devices).
    Scan {
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Show what each disk is attached to: controllers, SAS expanders one
    /// behind the other, port multipliers and USB hubs, as a tree.
    Drives,
    /// Show which files are in use, by whom and by what.
    OpenFiles {
        /// Folders too: those that programs are in.
        #[arg(long)]
        folders: bool,
    },
    /// Create a new array. Destroys everything on the named disks.
    Create {
        /// A parity disk, in row order (P, then Q, …). Repeat for more.
        #[arg(long = "parity", required_unless_present = "without_parity")]
        parity: Vec<PathBuf>,
        /// Without a parity disk: until one is added (paritas add --parity), a
        /// disk that fails takes its files with it.
        #[arg(long, conflicts_with = "parity")]
        without_parity: bool,
        /// A data disk, in slot order. Repeat for more.
        #[arg(long = "data", required = true)]
        data: Vec<PathBuf>,
        /// Region size for write tracking, e.g. 64M or 1G.
        #[arg(long, value_parser = parse_size, default_value = "64M")]
        region_size: u64,
        /// Allow disks that are not blank (have a partition table or other data).
        #[arg(long)]
        force: bool,
    },
    /// Start the array, repair parity after an unclean stop, run any pending
    /// rebuilds, and stop it cleanly. Ctrl-C stops cleanly after the current step.
    Run {
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Replace a missing member with a new disk (destroying its contents)
    /// and rebuild onto it. While `serve` runs, it does this and the rebuild
    /// runs in the background. Otherwise this starts the array, rebuilds,
    /// and stops it cleanly; Ctrl-C stops cleanly after the current step,
    /// and `run` or `serve` resumes the rebuild.
    Replace {
        /// The member to replace, as `status` names it: disk1, disk2, …, P,
        /// Q, or parity3 and up.
        member: String,
        /// The new disk. It may be the member's own stale disk, to re-add it.
        disk: PathBuf,
        /// Allow a disk that is not blank (has a partition table or other data).
        #[arg(long)]
        force: bool,
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Accept data disks that came back out of date (marked missing, but
    /// found) as they are, and rebuild parity from the data: the way back
    /// when more disks dropped out than parity covers but the disks are
    /// fine (a cable, hub or controller failed). What was written to them
    /// while they were missing is lost. With the array stopped; while
    /// `serve` runs, it then starts the array and rebuilds in the
    /// background.
    Trust {
        /// The data disks, as `status` names them: disk1, disk2, …
        #[arg(required = true)]
        members: Vec<String>,
        /// Confirm: what was written to them while missing is lost, and the
        /// array is unprotected until parity is rebuilt.
        #[arg(long)]
        yes: bool,
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        #[arg(last = true)]
        devices: Vec<PathBuf>,
    },
    /// Add a disk to the array as a new data disk (destroying its contents),
    /// folding it into parity; it can be used at once. A data disk larger
    /// than the smallest parity disk is used as far as that. With --parity,
    /// add it as a new parity disk instead (Q after P), computed from the
    /// data disks. While `serve` runs, the server does it, with the array in
    /// use or stopped, and the work goes on in the background. Otherwise this starts the array,
    /// adds the disk, runs the work, and stops cleanly; Ctrl-C stops after
    /// the current step, and `run` or `serve` resumes it.
    Add {
        /// The new disk.
        disk: PathBuf,
        /// Allow a disk that is not blank (has a partition table or other data).
        #[arg(long)]
        erase: bool,
        /// Add it as a parity disk.
        #[arg(long)]
        parity: bool,
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Check parity: `paritas serve`, if it runs, does it in the background.
    /// Without it, the array is started, checked, and stopped cleanly.
    Check {
        /// What to do about mismatches: report, rewrite (parity) or repair
        /// (fix the member identified as corrupt, data or parity).
        #[arg(long, value_parser = ["report", "rewrite", "repair"], default_value = "report")]
        policy: String,
        /// Pause the check `paritas serve` is running.
        #[arg(long, conflicts_with_all = ["resume", "cancel", "every", "hours"])]
        pause: bool,
        /// Resume a paused check. One that waits for its hours (--hours) goes
        /// on at once, and at any time from then on.
        #[arg(long, conflicts_with_all = ["cancel", "every", "hours"])]
        resume: bool,
        /// Cancel the check in progress.
        #[arg(long, conflicts_with_all = ["every", "hours"])]
        cancel: bool,
        /// Run a check every this many days (0: never), from the last one.
        #[arg(long, value_name = "DAYS")]
        every: Option<u32>,
        /// Have scheduled checks run between two times of day only, such as
        /// 01:00-06:00: they pause outside them, and go on the next day.
        /// `any` for any time. A check you start yourself runs at once.
        #[arg(long, value_name = "FROM-TO")]
        hours: Option<String>,
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Start the array and serve each data disk as a block device
    /// (/dev/ublkb<slot>), running pending rebuilds in the background.
    /// Keeps running while the array is stopped (`paritas stop`), ready to
    /// start it again (`paritas start`), until Ctrl-C or `paritas stop
    /// --exit`. Linux only.
    Serve {
        /// Do not start the array: wait for `paritas start`.
        #[arg(long)]
        no_start: bool,
        /// Read the disks' health (SMART) every this many minutes; 0 never.
        #[arg(long, value_name = "MINUTES", default_value_t = 30)]
        health_interval: u64,
        /// Hard disk temperature warning and critical limits, in °C.
        #[arg(long, value_name = "WARN,CRIT", default_value = "45,55", value_parser = parse_limits)]
        hdd_temp: (i64, i64),
        /// SSD and NVMe temperature warning and critical limits, in °C.
        #[arg(long, value_name = "WARN,CRIT", default_value = "60,70", value_parser = parse_limits)]
        ssd_temp: (i64, i64),
        /// How writes update parity: rmw (read-modify-write: reads the old
        /// data and parity, touching only the target and parity disks) or
        /// reconstruct (reads every other data disk instead; no reads from
        /// the target disk, but every disk spins).
        #[arg(long, value_parser = ["rmw", "reconstruct"], default_value = "rmw")]
        write_mode: String,
        /// Queues (and threads) per device. Defaults to the number of CPUs, at most 4.
        #[arg(long)]
        queues: Option<u16>,
        /// Wait up to this many seconds for every member disk to appear
        /// before starting. A member not found at start is marked missing,
        /// and must then be rebuilt.
        #[arg(long, value_name = "SECONDS", default_value_t = 0)]
        wait: u64,
        /// What to do at launch if, after the wait, a disk in use at the
        /// last stop is still not found: start (marking it missing; its
        /// data is emulated from parity) or hold (leave the array stopped
        /// until started with `paritas start` or from the web page, with
        /// the disk put back or without it). Disks already missing at the
        /// last stop are neither waited for nor held for.
        #[arg(long, value_parser = ["start", "hold"], default_value = "start")]
        if_disks_missing: String,
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Where to mount the devices' filesystems: <DIR>/disk1, <DIR>/disk2, …
        #[arg(long, value_name = "DIR", default_value = paritasd::fs::DEFAULT_MOUNT_ROOT)]
        mount_root: PathBuf,
        /// Mount nothing, disks or shares (filesystems are then mounted by hand).
        #[arg(long, conflicts_with = "mount_root")]
        no_mount: bool,
        /// Where share settings are kept.
        #[arg(long, value_name = "PATH", default_value = paritasd::shares::DEFAULT_CONFIG)]
        shares_file: PathBuf,
        /// Where the Samba share definitions are written (Samba's smb.conf
        /// must include it).
        #[arg(long, value_name = "PATH", default_value = paritasd::exports::DEFAULT_SMB_CONF)]
        smb_conf: PathBuf,
        /// Where the NFS exports are written.
        #[arg(long, value_name = "PATH", default_value = paritasd::exports::DEFAULT_EXPORTS)]
        exports: PathBuf,
        /// Where the notification settings are kept (see `paritas notify`).
        #[arg(long, value_name = "PATH", default_value = paritasd::notify::DEFAULT_SETTINGS)]
        notify_file: PathBuf,
        /// Where the notification history (notifications.json) and each
        /// disk's health history (health/) are kept.
        #[arg(long, value_name = "DIR", default_value = "/var/lib/paritas")]
        state_dir: PathBuf,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Stop the array served by `paritas serve` cleanly: ends network
    /// sharing, unmounts the shares and filesystems it mounted, and refuses
    /// while one is in use or a device is mounted elsewhere. The server
    /// keeps running, ready to start the array again.
    Stop {
        /// End `paritas serve` too.
        #[arg(long)]
        exit: bool,
    },
    /// Read and show the health (SMART data, temperature) of the array's
    /// disks, or of the disks given. Reads through `paritas serve` if it
    /// runs. Linux only; needs smartmontools.
    Health {
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Disks to read instead of the array's.
        disks: Vec<PathBuf>,
    },
    /// Start the array again under a running `paritas serve`, after a stop.
    Start {
        /// Start even if members are not found: they are marked missing,
        /// emulated from parity, and must be rebuilt.
        #[arg(long)]
        force: bool,
    },
    /// Make a filesystem on a data disk's array device, which must have
    /// none, and mount it. Needs `paritas serve` running. Asks to confirm.
    Format {
        /// The data disk, such as disk2.
        disk: String,
        /// The filesystem: xfs, btrfs or ext4.
        #[arg(long, value_parser = paritasd::fs::FILESYSTEMS, default_value = paritasd::fs::DEFAULT_FILESYSTEM)]
        filesystem: String,
        /// Format it even if it holds data Paritas does not know, such as a
        /// filesystem whose first blocks are damaged.
        #[arg(long)]
        erase: bool,
        /// Encrypt it. All data disks of an array are encrypted, or none; the
        /// server needs a passphrase first (paritas encryption setup).
        #[arg(long)]
        encrypt: bool,
        /// Do not ask to confirm.
        #[arg(long)]
        yes: bool,
    },
    /// Open the encrypted disks with the passphrase, or the recovery key. After
    /// a start, shares, Docker and virtual machines wait for it.
    Unlock {
        /// Read it from standard input.
        #[arg(long)]
        stdin: bool,
    },
    /// Encrypted disks: shows them; chooses the server's passphrase.
    Encryption {
        #[command(subcommand)]
        action: Option<encryption::EncryptionAction>,
    },
    /// Check a data disk's filesystem, and wait for it: nothing is changed.
    /// The disk is unmounted meanwhile, and its files are not in the shares.
    /// Needs `paritas serve` running.
    Fsck {
        /// The data disk, such as disk2.
        disk: String,
        /// Repair what is damaged. What cannot be kept is removed, or moved
        /// to the folder lost+found. Not for Btrfs.
        #[arg(long)]
        repair: bool,
        /// For XFS, if a repair says that its log is in the way: repair it
        /// without the changes in the log. The last files written before it
        /// failed may be lost.
        #[arg(long, requires = "repair")]
        drop_log: bool,
    },
    /// User shares: folders spanning the data disks, seen as one at
    /// /mnt/user/<share>. Needs `paritas serve` running.
    Share {
        #[command(subcommand)]
        action: ShareCommand,
    },
    /// Users who may use the shares over SMB: system accounts without a
    /// login, with a Samba password. Linux only; needs Samba.
    User {
        #[command(subcommand)]
        action: UserCommand,
    },
    /// The system's settings on the Paritas OS: host name, time zone,
    /// network, SSH keys, root's password. Kept on the USB stick. Elsewhere
    /// they are only shown.
    System {
        #[command(subcommand)]
        action: SystemCommand,
    },
    /// Notifications: the history kept by `paritas serve`, and where they
    /// are sent (email, push services). Disks missing, protection lost or
    /// regained, rebuilds, read errors, health getting worse, disks filling
    /// up, and self-test results are told.
    Notify {
        #[command(subcommand)]
        action: alerts::NotifyCommand,
    },
    /// A member disk's health in detail (SMART values, self-tests, health
    /// history), and SMART self-tests. Linux only; needs smartmontools.
    Smart {
        #[command(subcommand)]
        action: alerts::SmartCommand,
    },
    /// The cache: a fast disk outside the array that shares can write to
    /// first, and the mover that moves its files to the array. Needs
    /// paritas serve.
    Cache {
        #[command(subcommand)]
        action: cache::CacheCommand,
    },
    /// Empty a data disk: move its files to the other data disks, to take
    /// it out of use. Needs paritas serve.
    Empty {
        #[command(subcommand)]
        action: empty::EmptyCommand,
    },
    /// Take a data disk out of the array: it leaves the shares, and parity
    /// is changed to do without it, in the background. Empty it first
    /// (`paritas empty`). A missing disk can be taken out too. Needs
    /// paritas serve.
    Remove {
        /// The data disk, such as disk3.
        disk: String,
        /// Even though it was not emptied: its files leave the shares with
        /// it, and stay on it. Those of a missing disk are lost.
        #[arg(long)]
        with_files: bool,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Docker: run while the array is started, with its data on a data
    /// disk. The Paritas OS only; needs paritas serve.
    Docker {
        #[command(subcommand)]
        action: containers::DockerCommand,
    },
    /// Virtual machines: run while the array is started, with their disks on
    /// a data disk. The Paritas OS only; needs paritas serve.
    Vm {
        #[command(subcommand)]
        action: machines::VmCommand,
    },
    /// The transfers of files to and from other computers that are done on a
    /// schedule: show how they went, or do one now.
    Transfers {
        #[command(subcommand)]
        action: remote::TransfersCommand,
    },
    /// Mirror Backup: encrypted copies of shares on another Paritas server.
    /// The Paritas OS only; needs paritas serve.
    Mirror {
        #[command(subcommand)]
        action: mirror::MirrorCommand,
    },
    /// Who may reach the server: the networks it is in and Tailscale, unless
    /// more is allowed. Shows it, or changes what is given. The Paritas OS
    /// only; needs paritas serve.
    Allowlist {
        #[command(flatten)]
        change: remote::AllowlistChange,
    },
    /// Shares of other computers, mounted here over SMB: to read and write, or
    /// to read only. The Paritas OS only; needs paritas serve.
    RemoteShare {
        #[command(subcommand)]
        action: Option<remote::RemoteShareCommand>,
    },
    /// Tailscale: reach the server from anywhere, over a private network of
    /// your own devices. The Paritas OS only; needs paritas serve.
    Tailscale {
        #[command(subcommand)]
        action: remote::TailscaleCommand,
    },
    /// Removes the devices a server that died left for the next one (for
    /// paritas-gone.service).
    #[command(hide = true)]
    ReleaseDevices,
    /// The process that moves files for a server, which starts it itself.
    #[command(hide = true)]
    Hands {
        /// Held while it is there.
        lock: Option<PathBuf>,
    },
    /// A process that copies files for a server, which starts it itself.
    #[command(hide = true)]
    Errand,
    /// Get deleted files back from a data disk, as long as nothing else was
    /// written where they were. The disk is only read; they are written to a
    /// share on another disk. Needs paritas serve.
    Undelete {
        #[command(subcommand)]
        action: undelete::UndeleteCommand,
    },
    /// Checksums of the files on the data disks, to find silent damage:
    /// files whose contents changed though nobody wrote to them. Needs
    /// paritas serve.
    Checksums {
        #[command(subcommand)]
        action: sums::SumsCommand,
    },
    /// SAS cards (HBAs) with an LSI/Broadcom chip: what they are, and
    /// updating their firmware with Broadcom's own files. The Paritas OS
    /// only; needs paritas serve.
    Sas {
        #[command(subcommand)]
        action: sas::SasCommand,
    },
    /// A UPS (a battery the server is plugged into): how it is, and when the
    /// server shuts down in a power cut. The Paritas OS only; needs paritas
    /// serve.
    Ups {
        #[command(subcommand)]
        action: ups::UpsCommand,
    },
    /// Change the disk of a member that is in use for another one, as large
    /// or larger: a larger parity or data disk, or one that is getting
    /// worse. The array is protected meanwhile. Needs paritas serve.
    Swap {
        /// Which: disk1, disk2, …, P or Q.
        #[arg(required_unless_present = "cancel")]
        member: Option<String>,
        /// The new disk: everything on it is lost.
        #[arg(required_unless_present = "cancel")]
        disk: Option<PathBuf>,
        /// Erase it, if it is not blank.
        #[arg(long)]
        erase: bool,
        /// End it before it is done: the old disk stays.
        #[arg(long)]
        cancel: bool,
        /// With --cancel: in which array, if a disk is being changed in several.
        #[arg(long, requires = "cancel")]
        array: Option<String>,
    },
    /// Erase a disk that is not in the array, or the filesystem of a data
    /// disk, to format it anew: everything on it is lost. Never a disk that
    /// is in use. Its name has to be typed. Needs paritas serve.
    Erase {
        /// The disk: /dev/sdx, or disk1, disk2, … for a data disk's
        /// filesystem.
        disk: String,
        /// The disk's name again, for scripts, instead of typing it.
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Have a data disk use all of its disk. One that is larger than the
    /// smallest parity disk is used only as far as that; once parity is on
    /// larger disks, this makes the rest ready in the background, and the disk
    /// is larger once the array was stopped and started. Nothing on it
    /// changes. Needs paritas serve.
    Grow {
        /// Which: disk1, disk2, …
        disk: String,
        /// End it before it is done: the disk stays as large as it is.
        #[arg(long)]
        cancel: bool,
    },
    /// Optional packages: tools that stay installed across restarts and
    /// updates. The Paritas OS only; needs paritas serve.
    Package {
        #[command(subcommand)]
        action: machines::PackageCommand,
    },
    /// Wi-Fi: the networks there are, and joining one. The Paritas OS only;
    /// needs paritas serve.
    Wifi {
        #[command(subcommand)]
        action: Option<wifi::WifiAction>,
    },
    /// Docker Compose projects: their Compose files, kept with the
    /// settings, and their containers. Needs paritas serve.
    Compose {
        #[command(subcommand)]
        action: containers::ComposeCommand,
    },
    /// List the bytes of data disks that could not be rebuilt (another disk
    /// could not be read there, beyond what parity covers), and those
    /// rebuilt from parity a crash left in doubt (so possibly wrong), with
    /// the files that use them where the filesystem tells (XFS, with
    /// xfs_io). Lost bytes read as errors until written again. Needs
    /// paritas serve.
    Lost {
        /// Take a disk's data rebuilt from parity in doubt as checked (its
        /// files compared with a backup, or rewritten): no longer listed.
        #[arg(long, value_name = "DISK")]
        checked: Option<String>,
    },
    /// Spin a disk down and detach it from the system, so that it can be
    /// pulled out of a hot-swap bay. Refused for a disk in use (mounted, in
    /// the running array, or under another device). SCSI and SATA disks
    /// only. Linux only.
    Detach {
        /// The disk, such as /dev/sde.
        disk: PathBuf,
    },
    /// Look for disks put in since (rescans every SCSI and SATA
    /// controller). Linux only.
    Rescan,
    /// Pools: several disks as one Btrfs filesystem, with everything on two or
    /// three of them, beside the arrays.
    Pool {
        #[command(subcommand)]
        action: Option<pools::PoolAction>,
    },
    /// Several arrays on one server: which there are, and which are served.
    Array {
        #[command(subcommand)]
        action: Option<arrays::ArrayAction>,
    },
    /// Spin disks up in turn, for a power supply that many at once are too
    /// much for. Shows how that is set, or changes what is given.
    SpinUp {
        #[command(flatten)]
        change: SpinUpChange,
    },
    /// Spinning idle disks down: show each disk's delay and whether it is
    /// spun down (without an action), set the delays, or spin disks down
    /// now. Needs paritas serve.
    SpinDown {
        #[command(subcommand)]
        action: Option<SpinDownCommand>,
    },
    /// How the array starts with the server: shown, or changed with options.
    /// Used from the next start of the server on. Needs paritas serve.
    Startup {
        /// Whether it starts by itself.
        #[arg(long, value_parser = ["yes", "no"])]
        automatic: Option<String>,
        /// Seconds it waits for all its disks, at most 1800.
        #[arg(long, value_name = "SECONDS")]
        wait: Option<u32>,
        /// What to do if a disk that was in use at the last stop is still
        /// not found: hold (stay stopped until started by hand) or start
        /// (without it, marking it missing).
        #[arg(long, value_parser = ["hold", "start"])]
        if_disks_missing: Option<String>,
    },
    /// Serve the web interface until Ctrl-C: the running array's state,
    /// updated every 2 seconds, and, once logged in, replacing a missing
    /// disk and stopping the array.
    Web {
        /// Address and port to listen on. The default is reachable from this
        /// machine only; use 0.0.0.0:8443 (with HTTPS) for the network.
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: std::net::SocketAddr,
        /// HTTPS: on, off, or auto (on unless listening on localhost).
        /// Logging in from the network needs it; without it, the page
        /// shows nothing there.
        #[arg(long, value_parser = ["auto", "on", "off"], default_value = "auto")]
        tls: String,
        /// The HTTPS certificate (PEM). Without --cert and --key, a
        /// self-signed one is made at first start and kept in /var/lib/paritas.
        #[arg(long, requires = "key")]
        cert: Option<PathBuf>,
        /// The HTTPS certificate's private key (PEM).
        #[arg(long, requires = "cert")]
        key: Option<PathBuf>,
        /// The file holding the password's hash (see `web-password`).
        #[arg(long, default_value = paritas_web::auth::DEFAULT_PASSWORD_FILE)]
        password_file: PathBuf,
        /// Also listen for plain HTTP here (such as [::]:80), sending every
        /// request to the same page over HTTPS. Needs HTTPS.
        #[arg(long, value_name = "ADDRESS:PORT")]
        redirect: Option<std::net::SocketAddr>,
        /// Show a made-up array instead, to try the interface. Its password
        /// is "demo".
        #[arg(long)]
        demo: bool,
    },
    /// Set the web interface's password. Asks for it twice, or reads one
    /// line from standard input with --stdin. Takes effect at once.
    WebPassword {
        /// Where to store the password's hash.
        #[arg(long, default_value = paritas_web::auth::DEFAULT_PASSWORD_FILE)]
        password_file: PathBuf,
        /// Read the password from standard input instead of asking.
        #[arg(long)]
        stdin: bool,
        /// Turn two-step login off instead, such as when the phone with the
        /// codes is lost. The password stays.
        #[arg(long, conflicts_with = "stdin")]
        two_step_off: bool,
    },
    /// The certificate the web page is served with: show it, or use your own.
    Certificate {
        #[command(subcommand)]
        action: CertificateCommand,
    },
    /// Show an array's members and health: live from `paritas serve` if it
    /// runs, otherwise as recorded on its disks.
    Status {
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
}

fn main() -> ExitCode {
    // Output piped into a command that stops reading early (`| head`,
    // `| grep -q`) ends the program quietly, as for other commands,
    // rather than in a panic.
    // The servers keep it ignored: a client that hangs up (the control
    // socket's, a browser's) must give them an error, not end them; and
    // systemd counts an end by SIGPIPE as a clean exit, not restarted.
    // Parsed on a thread of its own, with a larger stack: clap's derived
    // parser for this many commands needs more than the 1 MiB a Windows
    // main thread has in a debug build. It has ended (joined) before
    // anything else is done.
    let cli = match std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(Cli::parse)
        .expect("a thread to parse the command line")
        .join()
    {
        Ok(cli) => cli,
        Err(panic) => std::panic::resume_unwind(panic),
    };
    #[cfg(unix)]
    if !matches!(cli.command, Command::Serve { .. } | Command::Web { .. }) {
        // SAFETY: done before any other thread exists.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
    SOCKET.set(cli.socket).expect("set once");
    let result = match cli.command {
        Command::Stop { exit } => stop_cmd(exit),
        Command::Start { force } => start_cmd(force),
        Command::Health { array, disks } => health_cmd(array, disks),
        Command::Format {
            disk,
            filesystem,
            erase,
            encrypt,
            yes,
        } => format_cmd(&disk, &filesystem, erase, encrypt, yes),
        Command::Unlock { stdin } => encryption::unlock(stdin),
        Command::Encryption { action } => encryption::run(action),
        Command::Fsck {
            disk,
            repair,
            drop_log,
        } => fsck_cmd(&disk, repair, drop_log),
        Command::Share { action } => share_cmd(action),
        Command::User { action } => user_cmd(action),
        Command::System { action } => system_cmd(action),
        Command::Notify { action } => alerts::notify_cmd(action),
        Command::Cache { action } => cache::cache_cmd(action),
        Command::Empty { action } => empty::empty_cmd(action),
        Command::Remove {
            disk,
            with_files,
            yes,
        } => empty::remove_cmd(disk, with_files, yes),
        Command::Docker { action } => containers::docker_cmd(action),
        Command::Compose { action } => containers::compose_cmd(action),
        Command::Vm { action } => machines::vm_cmd(action),
        Command::Package { action } => machines::package_cmd(action),
        Command::Transfers { action } => remote::transfers_cmd(action),
        Command::Mirror { action } => mirror::mirror_cmd(action),
        Command::Wifi { action } => wifi::run(action),
        Command::Tailscale { action } => remote::tailscale_cmd(action),
        Command::RemoteShare { action } => remote::remotes_cmd(action),
        Command::Allowlist { change } => remote::allowlist_cmd(change),
        Command::Ups { action } => ups::ups_cmd(action),
        Command::Sas { action } => sas::sas_cmd(action),
        Command::ReleaseDevices => release_devices(),
        Command::Hands { lock } => hands(lock),
        Command::Errand => errand(),
        Command::Checksums { action } => sums::sums_cmd(action),
        Command::Undelete { action } => undelete::undelete_cmd(action),
        Command::Swap {
            member,
            disk,
            erase,
            cancel,
            array,
        } => swap_cmd(member.zip(disk).filter(|_| !cancel), erase, array),
        Command::Erase { disk, confirm } => erase::erase_cmd(disk, confirm),
        Command::Grow { disk, cancel } => grow_cmd(disk, cancel),
        Command::Smart { action } => alerts::smart_cmd(action),
        Command::Lost { checked: None } => lost_cmd(),
        Command::Lost {
            checked: Some(member),
        } => lost_checked(member),
        Command::Detach { disk } => detach(&disk),
        Command::Rescan => rescan(),
        Command::SpinDown { action } => spin_down(action),
        Command::SpinUp { change } => spin_up(change),
        Command::Array { action } => arrays::run(action),
        Command::Pool { action } => pools::run(action),
        Command::Startup {
            automatic,
            wait,
            if_disks_missing,
        } => startup(automatic, wait, if_disks_missing),
        Command::Web {
            listen,
            tls,
            cert,
            key,
            password_file,
            redirect,
            demo,
        } => web(listen, &tls, cert, key, password_file, redirect, demo),
        Command::WebPassword {
            password_file,
            stdin,
            two_step_off,
        } => match two_step_off {
            true => web_two_step_off(&password_file),
            false => web_password(&password_file, stdin),
        },
        Command::Certificate { action } => certificate(action),
        Command::Scan { devices } => scan(devices),
        Command::Drives => drives_cmd(),
        Command::OpenFiles { folders } => open_files_cmd(folders),
        Command::Create {
            parity,
            without_parity: _,
            data,
            region_size,
            force,
        } => create_cmd(parity, data, region_size, force),
        Command::Status { array, devices } => status(array, devices),
        Command::Add {
            disk,
            erase,
            parity,
            array,
            devices,
        } => add(disk, erase, parity, array, devices),
        Command::Trust {
            members,
            yes,
            array,
            devices,
        } => trust(members, yes, array, devices),
        Command::Run { array, devices } => run(array, devices),
        Command::Replace {
            member,
            disk,
            force,
            array,
            devices,
        } => replace(&member, disk, force, array, devices),
        Command::Serve {
            no_start,
            health_interval,
            hdd_temp,
            ssd_temp,
            write_mode,
            queues,
            wait,
            if_disks_missing,
            array,
            mount_root,
            no_mount,
            shares_file,
            smb_conf,
            exports,
            notify_file,
            state_dir,
            devices,
        } => serve(
            &write_mode,
            queues,
            (
                Duration::from_secs(wait),
                no_start,
                if_disks_missing == "hold",
            ),
            (!no_mount).then_some(mount_root),
            (shares_file, smb_conf, exports, notify_file, state_dir),
            (array, devices),
            (
                (health_interval > 0).then(|| Duration::from_secs(health_interval * 60)),
                paritasd::health::Limits {
                    hdd_warn: hdd_temp.0,
                    hdd_crit: hdd_temp.1,
                    ssd_warn: ssd_temp.0,
                    ssd_crit: ssd_temp.1,
                },
            ),
        ),
        Command::Check {
            policy,
            pause,
            resume,
            cancel,
            every,
            hours,
            array,
            devices,
        } => {
            let action = if pause {
                Some("pause")
            } else if resume {
                Some("resume")
            } else if cancel {
                Some("cancel")
            } else if every.is_some() || hours.is_some() {
                Some("schedule")
            } else {
                None
            };
            check(&policy, action, (every, hours), array, devices)
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("paritas: {e}");
            ExitCode::FAILURE
        }
    }
}

type CmdResult = Result<(), Box<dyn std::error::Error>>;

static SOCKET: OnceLock<PathBuf> = OnceLock::new();

/// Sends a request to a running `paritas serve`; `None` if none is running.
fn ask_server(req: &Request) -> Result<Option<Response>, Box<dyn std::error::Error>> {
    #[cfg(unix)]
    {
        use paritasd::control::{ClientError, request};
        match request(SOCKET.get().expect("set in main"), req) {
            Ok(r) => Ok(Some(r)),
            Err(ClientError::NotRunning) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = req;
        Ok(None)
    }
}

/// Docker for the server: managed on the Paritas OS only, its settings
/// and projects with the others in `/etc/paritas`.
#[cfg(target_os = "linux")]
fn serve_docker() -> paritasd::docker::Docker {
    use paritasd::docker::{DEFAULT_CONFIG, DEFAULT_PROJECTS, Docker};
    Docker::new(
        paritasd::system::managed().then(|| PathBuf::from(DEFAULT_CONFIG)),
        PathBuf::from(DEFAULT_PROJECTS),
    )
}

/// Prints a server's message, or turns its error into ours.
/// `paritas drives`.
fn drives_cmd() -> CmdResult {
    let mut uses: Vec<(PathBuf, String)> = Vec::new();
    // Without the server, only the tree is known.
    let members = match ask_server(&Request::Status) {
        Ok(Some(Response::Status(s))) => {
            if let Some(disk) = s.cache.as_ref().and_then(|c| c.disk.clone()) {
                uses.push((disk, "cache".into()));
            }
            s.all().flat_map(|a| a.members.clone()).collect()
        }
        Ok(Some(Response::Stopped(s))) => s.members,
        _ => Vec::new(),
    };
    uses.extend(members.into_iter().filter_map(|m| Some((m.disk?, m.name))));
    // The disks of the arrays that are not started: only said of others.
    if let Ok(Some(Response::Arrays(arrays))) = ask_server(&Request::Arrays) {
        for a in arrays.into_iter().filter(|a| !a.served) {
            let of = match a.name {
                Some(name) => format!("of {name}, which is stopped"),
                None => "of an array that is not known here".into(),
            };
            uses.extend(a.devices.into_iter().map(|d| (d, of.clone())));
        }
    }
    let role = |d: &Path| {
        let of = uses.iter().find(|(disk, _)| disk == d);
        of.map(|(_, name)| name.clone())
    };
    let tree = paritasd::topology::read();
    if tree.drives.is_empty() {
        println!("no disks were found");
    }
    for line in paritasd::topology::lines(&tree, &role) {
        println!("{line}");
    }
    Ok(())
}

/// `paritas open-files`.
fn open_files_cmd(folders: bool) -> CmdResult {
    let open = match ask_server(&Request::OpenFiles)? {
        Some(Response::OpenFiles(open)) => open,
        Some(other) => return done(other),
        None => paritasd::open_files::read(Path::new(paritasd::fs::DEFAULT_MOUNT_ROOT)),
    };
    let shown: Vec<_> = open.files.iter().filter(|f| folders || !f.folder).collect();
    if shown.is_empty() {
        println!("no file is in use");
    }
    for f in shown {
        println!("{}{}", f.path.display(), if f.folder { "/" } else { "" });
        let mut about = f.places.clone();
        about.extend(f.bytes.map(human));
        about.extend(f.writing.then(|| "open to write".into()));
        about.extend(f.deleted.then(|| "deleted".into()));
        if !about.is_empty() {
            println!("  {}", about.join(", "));
        }
        for user in &f.users {
            let pids: Vec<String> = user.pids.iter().map(u32::to_string).collect();
            let pids = match pids.is_empty() {
                true => String::new(),
                false => format!(" (pid {})", pids.join(", ")),
            };
            println!("  used by {}{pids}", user.words());
        }
    }
    if open.left_out > 0 {
        println!("and {} more", open.left_out);
    }
    Ok(())
}

/// `paritas share doubles`.
fn doubles_cmd(clean: bool) -> CmdResult {
    let ask = |action: &str| {
        let action = action.to_owned();
        match ask_server(&Request::Doubles { action })? {
            Some(Response::Doubles(info)) => Ok(info),
            Some(Response::Error(why)) => Err(why.into()),
            Some(other) => Err(format!("unexpected answer: {other:?}").into()),
            None => Err::<_, Box<dyn std::error::Error>>("shares need the array served".into()),
        }
    };
    let mut info = ask(if clean { "clean" } else { "find" })?;
    while info.running {
        std::thread::sleep(Duration::from_millis(300));
        info = ask("show")?;
    }
    for line in &info.files {
        println!("{line}");
    }
    let left = info.same + info.different;
    if left > info.files.len() as u64 {
        println!("and {} more", left - info.files.len() as u64);
    }
    if info.removed > 0 {
        println!("{} removed, {} free again", info.removed, human(info.freed));
    }
    if !info.whole {
        return Err("it was ended before every share was looked through".into());
    }
    match (left, info.same) {
        (0, _) => println!("no file is on two disks"),
        (_, 0) => println!(
            "{left} file(s) differ: the share shows the first one. Look at both on their disks, \
             and delete the one that is not wanted"
        ),
        _ if clean => println!("{left} file(s) are left"),
        (_, same) => println!("{same} of {left} look the same: --clean removes the second ones"),
    }
    Ok(())
}

fn done(response: Response) -> CmdResult {
    match response {
        Response::Done(message) => {
            println!("{message}");
            Ok(())
        }
        Response::Error(why) => Err(why.into()),
        Response::Status(_)
        | Response::Stopped(_)
        | Response::Disks(_)
        | Response::Shares(_)
        | Response::Users(_)
        | Response::Arrays(_)
        | Response::Pools(_)
        | Response::OpenFiles(_)
        | Response::Undelete(_)
        | Response::Doubles(_)
        | Response::Tailscale(_)
        | Response::Remotes(_)
        | Response::MirrorReceiving(_)
        | Response::MirrorInvitation(_)
        | Response::MirrorSending(_)
        | Response::MirrorKey(_)
        | Response::MirrorVersions(_)
        | Response::Ups(_)
        | Response::Sas(_)
        | Response::Checksums(_)
        | Response::Snapshots(_)
        | Response::History(_)
        | Response::Usage(_)
        | Response::Transfers(_)
        | Response::Acme(_)
        | Response::HostKeys(_)
        | Response::RemoteFiles(_)
        | Response::UserShares(_)
        | Response::FileRoots(_)
        | Response::Files(_)
        | Response::FileJobs(_)
        | Response::Opened(_)
        | Response::System(_)
        | Response::Notifications(_)
        | Response::NotifySettings(_)
        | Response::WebPrefs(_)
        | Response::Stick(_)
        | Response::Update(_)
        | Response::Releases(_)
        | Response::DiskDetail(_)
        | Response::Docker(_)
        | Response::DockerObjects(_)
        | Response::DockerImages(_)
        | Response::Packages(_)
        | Response::Vms(_)
        | Response::VmImages(_)
        | Response::ContainerDetail(_)
        | Response::Allowlist(_)
        | Response::SpinUp(_)
        | Response::Encryption(_)
        | Response::Wifi(_)
        | Response::WifiNetworks(_)
        | Response::RecoveryKey(_)
        | Response::Text(_) => Err("unexpected answer from paritas serve".into()),
    }
}

/// The live status, if `paritas serve` runs with the array started.
fn server_status() -> Result<Option<ArrayStatus>, Box<dyn std::error::Error>> {
    Ok(match server_state()? {
        ServerState::Running(s) => Some(*s),
        _ => None,
    })
}

/// What `paritas serve` is doing.
enum ServerState {
    /// It is not running.
    Absent,
    /// It serves the array.
    Running(Box<ArrayStatus>),
    /// It runs with the array stopped.
    Stopped(paritasd::control::StoppedStatus),
}

fn server_state() -> Result<ServerState, Box<dyn std::error::Error>> {
    match ask_server(&Request::Status)? {
        None => Ok(ServerState::Absent),
        Some(Response::Status(s)) => Ok(ServerState::Running(s)),
        Some(Response::Stopped(s)) => Ok(ServerState::Stopped(s)),
        Some(other) => done(other).map(|()| ServerState::Absent),
    }
}

fn parse_limits(s: &str) -> Result<(i64, i64), String> {
    let (w, c) = s
        .split_once(',')
        .ok_or_else(|| format!("give two temperatures, such as 45,55, not '{s}'"))?;
    let w: i64 = w
        .trim()
        .parse()
        .map_err(|_| format!("bad temperature '{w}'"))?;
    let c: i64 = c
        .trim()
        .parse()
        .map_err(|_| format!("bad temperature '{c}'"))?;
    if w >= c {
        return Err("the warning limit must be below the critical one".into());
    }
    Ok((w, c))
}

/// `text`, its temperatures in the unit chosen on the web page (Settings ›
/// System), which the server is asked for once.
pub(crate) fn degrees(text: &str) -> String {
    static FAHRENHEIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let fahrenheit = *FAHRENHEIT.get_or_init(|| {
        matches!(
            ask_server(&Request::WebPrefs),
            Ok(Some(Response::WebPrefs(p))) if p.fahrenheit
        )
    });
    paritasd::units::degrees(text, fahrenheit)
}

pub(crate) fn print_disk_health(name: &str, disk: Option<&Path>, h: &paritasd::health::DiskHealth) {
    println!(
        "{name}{}: {}",
        disk.map(|d| format!(" ({})", d.display()))
            .unwrap_or_default(),
        h.state.name()
    );
    let mut facts = Vec::new();
    if let Some(m) = &h.model {
        facts.push(format!(
            "model {m}{}",
            h.serial
                .as_ref()
                .map(|s| format!(", serial {s}"))
                .unwrap_or_default()
        ));
    }
    if let Some(t) = h.temperature {
        facts.push(degrees(&format!("{t} °C")));
    }
    if let Some(hours) = h.power_on_hours {
        facts.push(format!("{hours} hours powered on"));
    }
    if let Some(p) = h.percentage_used {
        facts.push(format!("{p}% of endurance used"));
    }
    for (label, value) in [
        ("reallocated", h.reallocated),
        ("pending", h.pending),
        ("uncorrectable", h.uncorrectable),
        ("link CRC errors", h.crc_errors),
        ("media errors", h.media_errors),
    ] {
        if let Some(v) = value {
            facts.push(format!("{label} {v}"));
        }
    }
    if !facts.is_empty() {
        println!("  {}", facts.join(", "));
    }
    for p in &h.problems {
        println!("  problem: {}", degrees(p));
    }
    if let Some(n) = &h.note {
        println!("  note: {n}");
    }
}

fn health_cmd(array: Option<String>, disks: Vec<PathBuf>) -> CmdResult {
    if disks.is_empty() {
        let members = match ask_server(&Request::CheckHealth)? {
            Some(Response::Status(s)) => Some(s.members),
            Some(Response::Stopped(s)) => Some(s.members),
            Some(other) => return done(other),
            None => None,
        };
        if let Some(members) = members {
            for m in &members {
                match &m.health {
                    Some(h) => print_disk_health(&m.name, m.disk.as_deref(), h),
                    None => println!("{}: not present", m.name),
                }
                let facts = m.about.iter().flat_map(|a| {
                    [
                        a.connection().map(|c| format!("connected by {c}")),
                        a.serial.as_ref().map(|s| format!("serial {s}")),
                    ]
                });
                let facts: Vec<String> = facts.flatten().collect();
                if !facts.is_empty() {
                    println!("  {}", facts.join(", "));
                }
            }
            return Ok(());
        }
    }
    health_local(array, disks)
}

#[cfg(target_os = "linux")]
fn health_local(array: Option<String>, disks: Vec<PathBuf>) -> CmdResult {
    let limits = paritasd::health::Limits::default();
    if !disks.is_empty() {
        for d in &disks {
            let h = paritasd::health::read(d, &limits);
            print_disk_health(&d.display().to_string(), None, &h);
        }
        return Ok(());
    }
    let find = paritasd::arrays::Find {
        shares_file: None,
        array: parse_array(array)?,
        devices: Vec::new(),
    };
    let members = find.array_members();
    if members.is_empty() {
        return Err("no array disks found: name the disks to read".into());
    }
    for (member, path) in members {
        let h = paritasd::health::read(&path, &limits);
        print_disk_health(&member_name(member), Some(&path), &h);
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn health_local(_: Option<String>, _: Vec<PathBuf>) -> CmdResult {
    Err("reading disk health needs Linux".into())
}

fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (digits, shift) = match s.chars().last() {
        Some('K' | 'k') => (&s[..s.len() - 1], 10),
        Some('M' | 'm') => (&s[..s.len() - 1], 20),
        Some('G' | 'g') => (&s[..s.len() - 1], 30),
        _ => (s, 0),
    };
    let n: u64 = digits.parse().map_err(|_| format!("bad size '{s}'"))?;
    n.checked_shl(shift)
        .filter(|v| v >> shift == n)
        .ok_or_else(|| format!("size '{s}' too large"))
}

/// `s` with its first letter in capitals ("disk 2" → "Disk 2").
fn capitalise_first(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn devices_or_scan(devices: Vec<PathBuf>) -> Result<Vec<PathBuf>, paritasd::Error> {
    if devices.is_empty() {
        // Else every disk would be said to be unusable.
        #[cfg(unix)]
        // SAFETY: plain system call without arguments.
        if unsafe { libc::geteuid() } != 0 {
            return Err(paritasd::Error::State(
                "only root can read the disks: run it as root (sudo paritas …)".into(),
            ));
        }
        candidates()
    } else {
        Ok(devices)
    }
}

fn scan(devices: Vec<PathBuf>) -> CmdResult {
    let probes = probe_all(&devices_or_scan(devices)?);
    let mut any = false;
    for (path, p) in &probes {
        match p {
            Probe::NotMember => {}
            Probe::Member {
                superblock,
                copies,
                gpt_needs_repair,
            } => {
                any = true;
                let e = superblock.this_member();
                let mut notes = Vec::new();
                if replaced(superblock, &probes) {
                    notes.push("replaced since: not in the array any more".into());
                }
                if *copies != CopyStatus::BothCurrent {
                    notes.push(format!("{copies:?}"));
                }
                if *gpt_needs_repair {
                    notes.push("primary GPT damaged".into());
                }
                println!(
                    "{:<14} array {}  {:<9} {:<10} gen {:<4} {:>10}  {}",
                    path.display(),
                    superblock.array_uuid,
                    member_name(e.member),
                    state_name(e.state),
                    superblock.generation,
                    human(e.data_region_bytes),
                    notes.join(", ")
                );
            }
            Probe::Filling(f) => {
                any = true;
                println!(
                    "{:<14} array {}  being filled to become {}: {} of {}",
                    path.display(),
                    f.array_uuid,
                    member_name(f.member),
                    human(f.reached),
                    human(f.total)
                );
            }
            Probe::Unusable(err) => {
                any = true;
                println!("{:<14} unusable: {err}", path.display());
            }
        }
    }
    if !any {
        println!("no Paritas disks found");
    }
    let arrays = paritasd::arrays::found(&probes);
    if arrays.len() > 1 {
        let config = Path::new(paritasd::shares::DEFAULT_CONFIG);
        let names = paritasd::arrays::file_beside(config);
        let names = paritasd::arrays::ArraysFile::load(&names).unwrap_or_default();
        println!("\n{} arrays:", arrays.len());
        for (i, a) in arrays.iter().enumerate() {
            let sb = &a.superblock;
            let name = names.name(sb.array_uuid).unwrap_or("(no name yet)");
            println!("  {}  {name}: {}", sb.array_uuid, disk_numbers(sb));
            for b in &arrays[..i] {
                let both = paritasd::arrays::clash(sb, &b.superblock);
                if !both.is_empty() {
                    let both: Vec<String> = both.iter().map(|n| format!("disk {n}")).collect();
                    println!(
                        "    has {} in common with {}: the two cannot be served together",
                        paritasd::names::list(&both),
                        b.superblock.array_uuid
                    );
                }
            }
        }
    }
    Ok(())
}

/// An array's data disks: "disks 6, 7 and 8".
fn disk_numbers(sb: &Superblock) -> String {
    let slots = paritasd::arrays::slots(sb);
    let names: Vec<String> = slots
        .iter()
        .map(|s| member_name(Member::Data(*s)))
        .collect();
    paritasd::names::list(&names)
}

/// Whether the disk with `superblock` was replaced: the newest superblock of
/// its array among `probes` does not name it any more.
fn replaced(superblock: &Superblock, probes: &[(PathBuf, Probe)]) -> bool {
    probes
        .iter()
        .filter_map(|(_, p)| match p {
            Probe::Member { superblock: s, .. } if s.array_uuid == superblock.array_uuid => Some(s),
            _ => None,
        })
        .max_by_key(|s| s.generation)
        .is_some_and(|newest| {
            !newest
                .members
                .iter()
                .any(|m| m.uuid == superblock.member_uuid)
        })
}

fn create_cmd(
    parity: Vec<PathBuf>,
    data: Vec<PathBuf>,
    region_size: u64,
    force: bool,
) -> CmdResult {
    // A running server makes it, and starts it, beside what it serves.
    if region_size == paritas_core::format::DEFAULT_REGION_SIZE {
        let named = |disks: &[PathBuf]| -> std::io::Result<Vec<PathBuf>> {
            disks.iter().map(std::path::absolute).collect()
        };
        let request = Request::Create {
            parity: named(&parity)?,
            data: named(&data)?,
            erase: force,
            unprotected: parity.is_empty(),
        };
        if let Some(response) = ask_server(&request)? {
            return done(response);
        }
    }
    if !force {
        for path in parity.iter().chain(&data) {
            if !is_blank(path)? {
                let what = match probe(path) {
                    Probe::Member { superblock, .. } => {
                        format!("a member of array {}", superblock.array_uuid)
                    }
                    _ => "not blank (it has a partition table or other data)".into(),
                };
                return Err(format!(
                    "{} is {what}; pass --force to destroy its contents",
                    path.display()
                )
                .into());
            }
        }
    }
    // Other arrays keep their numbers. One whose disks are all taken for this
    // one is gone.
    let given: Vec<PathBuf> = parity.iter().chain(&data).cloned().collect();
    let config = Path::new(paritasd::shares::DEFAULT_CONFIG);
    let taken = paritasd::arrays::taken_now(config, None, &given)?;
    let sb = paritasd::array::create_beside(
        &CreateSpec {
            parity,
            data: data.clone(),
            region_size,
        },
        &taken,
    )?;
    println!("created array {}", sb.array_uuid);
    if !taken.is_empty() {
        println!(
            "its data disks are {}: the numbers before are another array's",
            disk_numbers(&sb)
        );
    }
    for (path, whole, used) in paritasd::array::unused(&sb, &data) {
        println!("{}", paritasd::array::unused_words(&path, whole, used));
    }
    if sb.has_parity() {
        println!(
            "parity will be computed when the array first starts; until then it is unprotected"
        );
    } else {
        println!("nothing protects it until a parity disk is added: paritas add --parity <DISK>");
    }
    Ok(())
}

/// `hourly=24,daily=7`, or `off`.
fn parse_snapshots(text: &str) -> Result<paritasd::snapshots::Keep, String> {
    let mut keep = paritasd::snapshots::Keep::default();
    if text.trim() == "off" {
        return Ok(keep);
    }
    for part in text.split(',') {
        let wrong =
            || format!("{part:?}: give kinds and numbers, such as hourly=24,daily=7, or off");
        let (kind, n) = part.split_once('=').ok_or_else(wrong)?;
        let n: u32 = n.trim().parse().map_err(|_| wrong())?;
        match kind.trim() {
            "hourly" => keep.hourly = n,
            "daily" => keep.daily = n,
            "weekly" => keep.weekly = n,
            "monthly" => keep.monthly = n,
            _ => return Err(wrong()),
        }
    }
    keep.check()?;
    Ok(keep)
}

fn share_snapshots(share: String, take: Option<String>, remove: Option<usize>) -> CmdResult {
    use crate::machines::ask;
    let list = || match ask(Request::Snapshots {
        share: share.clone(),
    })? {
        Response::Snapshots(s) => Ok(s),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    };
    let act = |action: &str, label, time| {
        ask(Request::SnapshotsAct {
            share: share.clone(),
            action: action.into(),
            label,
            time,
        })
    };
    if let Some(label) = take {
        match act("take", Some(label), None)? {
            Response::Error(e) => return Err(e.into()),
            _ => loop {
                std::thread::sleep(Duration::from_millis(300));
                let s: paritasd::snapshots::ShareSnapshots =
                    list().map_err(|e: Box<dyn std::error::Error>| e)?;
                if !s.taking {
                    if let Some(why) = s.problem {
                        return Err(why.into());
                    }
                    break;
                }
            },
        }
    } else if let Some(n) = remove {
        let there = list()?;
        let one = n.checked_sub(1).and_then(|i| there.snapshots.get(i));
        let time = one.ok_or("there is no snapshot of that number")?.time;
        done(act("remove", None, Some(time))?)?;
    }
    let s = list()?;
    if s.snapshots.is_empty() {
        println!("share {share} has no snapshots");
    }
    for (i, one) in s.snapshots.iter().enumerate() {
        println!(
            "{:>3}  {}  {}{}",
            i + 1,
            paritasd::notify::format_time(one.time),
            one.path.display(),
            one.label
                .as_ref()
                .map(|l| format!("  {l}"))
                .unwrap_or_default()
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn release_devices() -> CmdResult {
    if paritasd::serve::give_up_devices() {
        println!("removed: nothing served them any more");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn hands(lock: Option<PathBuf>) -> CmdResult {
    Ok(paritasd::hands::run(lock.as_deref())?)
}

#[cfg(target_os = "linux")]
fn errand() -> CmdResult {
    Ok(paritasd::errands::run()?)
}

#[cfg(not(target_os = "linux"))]
fn errand() -> CmdResult {
    release_devices()
}

#[cfg(not(target_os = "linux"))]
fn hands(_: Option<PathBuf>) -> CmdResult {
    release_devices()
}

#[cfg(not(target_os = "linux"))]
fn release_devices() -> CmdResult {
    Err("the array devices are Linux's (ublk)".into())
}

fn parse_array(array: Option<String>) -> Result<Option<Uuid>, String> {
    array
        .map(|s| parse_uuid(&s).ok_or_else(|| format!("bad array UUID '{s}'")))
        .transpose()
}

/// Prints progress at most every two seconds, with a rate.
struct Meter {
    label: String,
    started: Instant,
    last: Option<Instant>,
    /// How long after one line the next comes at the earliest.
    every: Duration,
}

impl Meter {
    fn new(label: impl Into<String>) -> Meter {
        Meter {
            label: label.into(),
            started: Instant::now(),
            last: None,
            every: Duration::from_secs(2),
        }
    }

    /// For the journal, which keeps every line: one a minute.
    #[cfg(target_os = "linux")]
    fn for_the_journal(self) -> Meter {
        Meter {
            every: Duration::from_secs(60),
            ..self
        }
    }

    /// `done` and `total` in bytes, or in units if `bytes` is false.
    fn update(&mut self, done: u64, total: u64, start: u64, bytes: bool) {
        let now = Instant::now();
        let finished = done >= total;
        if !finished && self.last.is_some_and(|t| now - t < self.every) {
            return;
        }
        self.last = Some(now);
        let pct = 100.0 * done as f64 / total.max(1) as f64;
        if bytes {
            // No rate from the first moments: one step over almost no
            // time reads as an absurd speed.
            let secs = (now - self.started).as_secs_f64();
            let rate = if secs >= 1.0 {
                format!("  {}/s", human(((done - start) as f64 / secs) as u64))
            } else {
                String::new()
            };
            println!(
                "{}: {pct:5.1}%  {} of {}{rate}",
                self.label,
                human(done),
                human(total)
            );
        } else {
            println!("{}: {pct:5.1}%  {done} of {total}", self.label);
        }
    }
}

fn start_array(
    array: Option<String>,
    devices: Vec<PathBuf>,
) -> Result<Array, Box<dyn std::error::Error>> {
    start_array_with(array, devices, WriteMode::Auto, Duration::ZERO)
}

/// Waits up to `wait` until every member of the array is found, saying
/// which are being waited for.
///
/// The new disk of a change under way (`changes`) is waited for too: without
/// it, what was copied is of no more use.
fn wait_for_members(
    find: &paritasd::arrays::Find,
    wait: Duration,
    changes: Option<&paritasd::change::Changes>,
) -> CmdResult {
    let started = Instant::now();
    let deadline = started + wait;
    let mut told = false;
    loop {
        let probes = probe_all(&devices_or_scan(find.devices.clone())?);
        let awaited = changes.and_then(|c| c.awaited(&probes));
        // One of which there is nothing may have been taken out: not waited for
        // as long, but for the first one, in whose place no other starts.
        let mut others = find.awaited(&probes);
        let chosen = find.choose(&probes);
        let soon = started.elapsed() < NO_ARRAY_WAIT;
        if !soon {
            others.arrays.clear();
        }
        others.arrays.extend(others.first.take());
        let others = others.disks.into_iter().chain(
            others
                .arrays
                .into_iter()
                .map(|name| format!("the disks of {name}")),
        );
        let others: Vec<String> = others.collect();
        let inspection = match chosen {
            Ok(array) => inspect(probes, array).0.map_err(|_| false),
            Err(_) => Err(true),
        };
        let missing: Vec<String> = match &inspection {
            // Disks already missing at the last stop (dead, or taken out)
            // are not waited for.
            Ok(i) if i.newly_missing().is_empty() && awaited.is_none() && others.is_empty() => {
                return Ok(());
            }
            Ok(i) => i
                .newly_missing()
                .iter()
                .map(|&m| member_name(m))
                .chain(awaited.map(|m| format!("the new disk of {m}")))
                .chain(others)
                .collect(),
            Err(true) => others,
            // No disk of any array after a while: there is probably none
            // (a new system), so do not wait it out.
            Err(_) if started.elapsed() >= NO_ARRAY_WAIT => {
                println!("no array disks found after {}s", NO_ARRAY_WAIT.as_secs());
                return Ok(());
            }
            Err(_) => vec!["the array's disks".into()],
        };
        if Instant::now() >= deadline {
            println!(
                "still missing after {}s: {}",
                wait.as_secs(),
                missing.join(", ")
            );
            return Ok(());
        }
        if !told {
            println!(
                "waiting up to {}s for {}",
                wait.as_secs(),
                missing.join(", ")
            );
            told = true;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(target_os = "linux")]
/// Why the array was held back at boot, for `gone`, the disks in use at
/// the last stop that were not found.
fn held_message(gone: &[Member], parity: bool) -> String {
    let names: Vec<String> = gone
        .iter()
        .map(|&m| capitalise_first(&member_name(m)))
        .collect();
    let one = names.len() == 1;
    let (was, it, they_are, their) = if one {
        ("was", "it", "it is", "its")
    } else {
        ("were", "them", "they are", "their")
    };
    format!(
        "{} {was} not found at boot, so the array was not started. Put {it} back and start \
         the array, or start it without {it} (paritas start --force, or Start on the web \
         page): \
         {they_are} then marked missing, {} until {they_are} back.",
        names.join(" and "),
        if parity {
            format!("{their} data emulated from parity")
        } else {
            format!("and {their} files cannot be read, as there is no parity disk,")
        }
    )
}

/// How long `--wait` waits when not a single array disk has appeared.
const NO_ARRAY_WAIT: Duration = Duration::from_secs(20);

fn start_array_with(
    array: Option<String>,
    devices: Vec<PathBuf>,
    write_mode: WriteMode,
    wait: Duration,
) -> Result<Array, Box<dyn std::error::Error>> {
    match server_state()? {
        ServerState::Absent => {}
        ServerState::Running(s) => {
            return Err(format!(
                "array {} is being served by `paritas serve` (process {}); \
                 stop it first with `paritas stop --exit`",
                s.array_uuid, s.pid
            )
            .into());
        }
        ServerState::Stopped(s) => {
            return Err(format!(
                "`paritas serve` (process {}) runs with the array stopped: start it with \
                 `paritas start`, or end the server first with `paritas stop --exit`",
                s.pid
            )
            .into());
        }
    }
    start_found(parse_array(array)?, devices, write_mode, wait, false, false)
        .map(|(started, _)| started)
}

/// A notification to raise about a start: level, subject and body.
type Notice = paritasd::catch_up::Notice;

/// Starts the array found on `devices` (every disk if empty), waiting up to
/// `wait` for its members, and reports what happened. Disks found again
/// are brought back and an unclean stop resynced, at once or, with
/// `background` (for `paritas serve`), planned for
/// [`Array::catch_up`] while the array is served. Returns the array and
/// the notifications to send.
fn start_found(
    array: Option<Uuid>,
    devices: Vec<PathBuf>,
    write_mode: WriteMode,
    wait: Duration,
    allow_lost: bool,
    background: bool,
) -> Result<(Array, Vec<Notice>), Box<dyn std::error::Error>> {
    let options = StartOptions {
        array,
        write_mode,
        allow_lost,
    };
    if !wait.is_zero() {
        let find = paritasd::arrays::Find {
            array: options.array,
            devices: devices.clone(),
            shares_file: None,
        };
        wait_for_members(&find, wait, None)?;
    }
    let (started, report) = Array::start(probe_all(&devices_or_scan(devices)?), &options)?;
    let sb = started.superblock();
    println!(
        "started array {} (generation {})",
        sb.array_uuid, sb.generation
    );
    for (path, e) in &report.unusable {
        println!("warning: {} is unusable: {e}", path.display());
    }
    for (path, what) in &report.repaired {
        println!("repaired {}: {what}", path.display());
    }
    for m in &report.newly_missing {
        println!(
            "{} was not found and is now marked missing",
            member_name(*m)
        );
    }
    for (m, path) in &report.stale {
        println!(
            "{} ({}) is out of date and must be rebuilt",
            member_name(*m),
            path.display()
        );
    }
    let mut notices = Vec::new();
    for told in paritasd::catch_up::growth(&report) {
        println!("{}: {}", told.1, told.2);
        notices.push(told);
    }
    if background {
        // `paritas serve` brings disks back and resyncs while serving.
        let unit = started.record_unit();
        for (m, path, units) in &report.returning {
            println!(
                "{} ({}) is back: brought up to date in the background ({} out of date)",
                member_name(*m),
                path.display(),
                human(units * unit)
            );
        }
        started.plan_resync(!report.was_clean, report.bitmap_lost);
        if !report.was_clean {
            println!(
                "the array was not stopped cleanly: resyncing {} in the background",
                if report.bitmap_lost {
                    "all parity".to_string()
                } else {
                    format!("{} region(s)", report.dirty_regions)
                }
            );
        }
        return Ok((started, notices));
    }
    if !report.returning.is_empty() {
        notices.extend(bring_back(&started, &report)?);
    }
    if !report.was_clean {
        if report.bitmap_lost {
            println!(
                "the array was not stopped cleanly and no write record survived: resyncing all parity"
            );
        } else {
            println!(
                "the array was not stopped cleanly: resyncing {} region(s)",
                report.dirty_regions
            );
        }
    }
    started.plan_resync(!report.was_clean, report.bitmap_lost);
    let mut meter = Meter::new("resync");
    loop {
        match started.catch_up()? {
            Some(paritasd::runtime::CatchUpEvent::Resynced(done)) => {
                if done.unclean {
                    println!(
                        "resync done: {} parity byte(s) corrected{}",
                        done.found.mismatched,
                        if done.found.skipped.is_empty() {
                            String::new()
                        } else {
                            format!(
                                ", {} range(s) could not be checked",
                                done.found.skipped.len()
                            )
                        }
                    );
                } else if done.doubted_after < done.doubted_before {
                    println!(
                        "parity left in doubt by an earlier crash recomputed in {}: {} byte(s) corrected",
                        human(done.doubted_before - done.doubted_after),
                        done.found.mismatched
                    );
                }
                let told = paritasd::catch_up::resynced(&done, &started);
                for (_, subject, body) in &told {
                    if subject.starts_with("Parity is in doubt") {
                        println!("{body}");
                    }
                }
                notices.extend(told);
                break;
            }
            Some(_) => {
                if let Some((_, done, total)) = started.catching_up() {
                    meter.update(done, total, 0, false);
                }
            }
            None => break,
        }
    }
    Ok((started, notices))
}

/// Brings back the members found again at start, and says how it went.
fn bring_back(
    started: &Array,
    report: &paritasd::runtime::StartReport,
) -> Result<Vec<Notice>, Box<dyn std::error::Error>> {
    let unit = started.record_unit();
    for (m, path, units) in &report.returning {
        println!(
            "{} ({}) is back: {} out of date in {}",
            member_name(*m),
            path.display(),
            if *units == 0 { "it was not" } else { "it is" },
            if *units == 0 {
                "any place".to_string()
            } else {
                human(units * unit)
            }
        );
    }
    let mut meter = Meter::new("bring back");
    let done = started.bring_back(|n, total| meter.update(n, total, 0, false))?;
    let (notice, left) = paritasd::catch_up::brought_back(&done, unit);
    let mut notices = Vec::new();
    if let Some(notice) = notice {
        println!("{}. {}", notice.1, notice.2);
        notices.push(notice);
    }
    for line in left {
        println!("{line}");
    }
    Ok(notices)
}

fn stop_array(array: Array) -> CmdResult {
    let sb = array.stop()?;
    println!("stopped cleanly (generation {})", sb.generation);
    Ok(())
}

fn interrupt_flag() -> Result<Arc<AtomicBool>, Box<dyn std::error::Error>> {
    let flag = Arc::new(AtomicBool::new(false));
    let f = flag.clone();
    ctrlc::set_handler(move || {
        if f.swap(true, Ordering::SeqCst) {
            eprintln!("still finishing the current step; it will stop shortly");
        } else {
            eprintln!("stopping after the current step...");
        }
    })?;
    Ok(flag)
}

fn run(array: Option<String>, devices: Vec<PathBuf>) -> CmdResult {
    let stop = interrupt_flag()?;
    let started = start_array(array, devices)?;
    run_operations(&started, &stop)?;
    report_health(&started);
    stop_array(started)
}

fn replace(
    member: &str,
    disk: PathBuf,
    force: bool,
    array: Option<String>,
    devices: Vec<PathBuf>,
) -> CmdResult {
    let member = parse_member(member)?;
    let request = Request::Replace {
        member: member_name(member),
        disk: std::path::absolute(&disk)?,
        force,
    };
    if let Some(response) = ask_server(&request)? {
        // Without parity there is nothing to wait for.
        let rebuilding = matches!(&response, Response::Done(d) if d.contains("rebuilding"));
        done(response)?;
        if rebuilding {
            println!("`paritas status` shows its progress");
        }
        return Ok(());
    }
    // Check everything that can be checked before starting the array, which
    // writes to its disks.
    let devices = devices_or_scan(devices)?;
    let (inspection, _) = inspect(probe_all(&devices), parse_array(array.clone())?);
    let next = inspection?.assembly.next_superblock();
    let Some(entry) = next.members.iter().find(|e| e.member == member) else {
        return Err(format!("the array has no {}", member_name(member)).into());
    };
    if entry.state != MemberState::Missing {
        return Err(format!(
            "{} is {}; only a missing member can be replaced",
            member_name(member),
            state_name(entry.state)
        )
        .into());
    }
    if !force {
        // Its own stale disk, being re-added, needs no --force.
        check_replacement_disk(&disk, next.array_uuid, member)?;
    }
    let stop = interrupt_flag()?;
    let started = start_array(array, devices)?;
    let back = started
        .superblock()
        .members
        .iter()
        .any(|e| e.member == member && e.state != MemberState::Missing);
    if back {
        println!(
            "{} came back and was brought up to date by the start: nothing to replace",
            member_name(member)
        );
        return stop_array(started);
    }
    let dev = BlockDevice::open(&disk, true)?;
    if let Err(e) = started.replace(member, dev) {
        stop_array(started)?;
        return Err(e.into());
    }
    println!(
        "{} replaced by {}; rebuilding",
        member_name(member),
        disk.display()
    );
    run_operations(&started, &stop)?;
    report_health(&started);
    stop_array(started)
}

fn trust(
    members: Vec<String>,
    yes: bool,
    array: Option<String>,
    devices: Vec<PathBuf>,
) -> CmdResult {
    let parsed = members
        .iter()
        .map(|m| parse_member(m))
        .collect::<Result<Vec<_>, _>>()?;
    let names: Vec<String> = parsed.iter().map(|&m| member_name(m)).collect();
    if !yes {
        return Err(format!(
            "accepting {} as {} loses what was written to {} while missing, and leaves the \
             array unprotected until parity is rebuilt; pass --yes to go ahead",
            paritasd::names::list(&names),
            if names.len() == 1 {
                "it is"
            } else {
                "they are"
            },
            if names.len() == 1 { "it" } else { "them" }
        )
        .into());
    }
    if let Some(response) = ask_server(&Request::Trust {
        members: names.clone(),
    })? {
        done(response)?;
        println!("`paritas status` shows its progress");
        return Ok(());
    }
    let sb = paritasd::array::trust(
        probe_all(&devices_or_scan(devices)?),
        parse_array(array)?,
        &parsed,
    )?;
    println!(
        "{} accepted as {} (generation {}); `paritas run` rebuilds parity",
        paritasd::names::list(&names),
        if names.len() == 1 {
            "it is"
        } else {
            "they are"
        },
        sb.generation
    );
    Ok(())
}

fn add(
    disk: PathBuf,
    erase: bool,
    parity: bool,
    array: Option<String>,
    devices: Vec<PathBuf>,
) -> CmdResult {
    let request = Request::AddDisk {
        disk: std::path::absolute(&disk)?,
        erase,
        parity,
        array: array.clone(),
    };
    if let Some(response) = ask_server(&request)? {
        done(response)?;
        println!("`paritas status` shows its progress");
        return Ok(());
    }
    if !erase && !is_blank(&disk)? {
        return Err(format!(
            "{} is not blank (it has a partition table or other data); pass --erase to destroy its contents",
            disk.display()
        )
        .into());
    }
    // Refused by what the disks say, before the array is started for it.
    let devices = devices_or_scan(devices)?;
    let mut others = Default::default();
    if let (Ok(found), _) = inspect(probe_all(&devices), parse_array(array.clone())?) {
        let a = found.assembly;
        let members: Vec<PathBuf> = a.present.values().cloned().collect();
        let mut sb = a.next_superblock();
        // Those that a start brings back are in use by then.
        let back = paritasd::runtime::returning_members(&a);
        for e in sb.members.iter_mut().filter(|e| back.contains(&e.member)) {
            e.state = paritas_core::format::superblock::MemberState::Active;
        }
        let taken = paritasd::arrays::taken_now(
            Path::new(paritasd::shares::DEFAULT_CONFIG),
            Some(sb.array_uuid),
            &[],
        )?;
        paritasd::runtime::can_add(&sb, &members, &disk, parity, &taken)?;
        others = taken;
    }
    let stop = interrupt_flag()?;
    let started = start_array(array, devices)?;
    let added = BlockDevice::open(&disk, true).and_then(|dev| {
        if parity {
            started.add_parity_disk(dev)
        } else {
            started.add_data_disk_beside(dev, &others)
        }
    });
    let added = match added {
        Ok(added) => added,
        Err(e) => {
            stop_array(started)?;
            return Err(e.into());
        }
    };
    println!(
        "{}",
        added
            .words(&disk, None)
            .replace("the array is starting, and ", "")
    );
    run_operations(&started, &stop)?;
    report_health(&started);
    stop_array(started)
}

/// Runs pending operations with progress until they finish or `stop` is set.
fn run_operations(started: &Array, stop: &AtomicBool) -> CmdResult {
    let mut meter: Option<(Vec<Member>, Meter, u64)> = None;
    while !stop.load(Ordering::SeqCst) {
        let step_started = Instant::now();
        let Some(step) = started.step()? else { break };
        if let Some(why) = &step.set_aside {
            println!("set aside: {why}; the other operations go on");
            meter = None;
            continue;
        }
        let names: Vec<String> = step.members.iter().map(|&m| member_name(m)).collect();
        let label = format!(
            "{} {}",
            names.join(" + "),
            state_words(&format!("{:?}", step.state).to_lowercase())
        );
        if meter.as_ref().is_none_or(|(m, ..)| *m != step.members) {
            // Measure the rate from the start of this first step.
            let mut m = Meter::new(label.clone());
            m.started = step_started;
            let start = step.from;
            meter = Some((step.members.clone(), m, start));
        }
        let (_, m, start) = meter.as_mut().unwrap();
        m.update(step.reached, step.total, *start, true);
        if step.done {
            println!("{label}: done");
            meter = None;
        }
    }
    if stop.load(Ordering::SeqCst) && started.has_operations() {
        println!("stopped part-way; `paritas run` or `paritas serve` resumes from here");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn serve(
    write_mode: &str,
    queues: Option<u16>,
    (wait, no_start, hold): (Duration, bool, bool),
    mount_root: Option<PathBuf>,
    (shares_file, smb_conf, exports, notify_file, state_dir): (
        PathBuf,
        PathBuf,
        PathBuf,
        PathBuf,
        PathBuf,
    ),
    (array, devices): (Option<String>, Vec<PathBuf>),
    (health_interval, limits): (Option<Duration>, paritasd::health::Limits),
) -> CmdResult {
    use paritasd::serve::{Event, Find, ServeOptions, daemon};
    let mode = match write_mode {
        "reconstruct" => WriteMode::ReconstructWrite,
        _ => WriteMode::ReadModifyWrite,
    };
    let running = match server_state()? {
        ServerState::Absent => None,
        ServerState::Running(s) => Some(s.pid),
        ServerState::Stopped(s) => Some(s.pid),
    };
    if let Some(pid) = running {
        return Err(format!(
            "paritas serve is already running (process {pid}): stop it first with \
             `paritas stop --exit`"
        )
        .into());
    }
    let exit = interrupt_flag()?;
    let array = parse_array(array)?;
    let find = Find {
        array,
        devices,
        shares_file: Some(shares_file.clone()),
    };
    let names_file = shares_file.clone();
    let prefs = Arc::new(paritasd::prefs::Prefs::new(Some(
        state_dir.join("web-ui.json"),
    )));
    // As chosen on the web page or with `paritas startup`, before the options.
    let startup = prefs.get().startup;
    let wait = startup
        .wait_seconds
        .map_or(wait, |s| Duration::from_secs(s.into()));
    let hold = startup.hold_if_missing.unwrap_or(hold);
    let no_start = startup.automatic.map_or(no_start, |a| !a);
    let remotes = paritasd::remotes::Remotes::new(
        machines::managed().then(|| paritasd::remotes::DEFAULT_CONFIG.into()),
        mount_root
            .as_deref()
            .unwrap_or(Path::new(paritasd::fs::DEFAULT_MOUNT_ROOT)),
    );
    let mut options = ServeOptions {
        socket: SOCKET.get().cloned(),
        mount_root,
        shares_file,
        smb_conf,
        exports,
        health_interval,
        limits,
        health_log: Arc::new(paritasd::health::HealthLog::new(Some(
            state_dir.join("health"),
        ))),
        notifier: paritasd::notify::Notifier::new(
            notify_file,
            state_dir.join("notifications.json"),
        ),
        checks: Arc::new(paritasd::check::Checks::new(Some(
            state_dir.join("parity-checks.json"),
        ))),
        prefs,
        acks: Arc::new(paritasd::health::Acknowledgements::new(Some(
            state_dir.join("health-acks.json"),
        ))),
        emptying: Arc::new(paritasd::empty::Emptying::new(Some(
            state_dir.join("emptying.json"),
        ))),
        changes: Arc::new(paritasd::change::Changes::new(Some(
            state_dir.join("disk-change.json"),
        ))),
        certificate: Arc::new(paritasd::certificate::Watch::new(Some(
            state_dir.join("certificate-told.json"),
        ))),
        self_test_schedule: Arc::new(paritasd::self_tests::Schedule::new(Some(
            state_dir.join("self-tests.json"),
        ))),
        announcer: Arc::new(paritasd::announce::Announcer::new(Some(
            state_dir.join("releases.json"),
        ))),
        spin_down: Arc::new(paritasd::spindown::SpinDown::new(Some(
            state_dir.join("spin-down.json"),
        ))),
        spin_up: Arc::new(paritasd::spinup::SpinUp::new(Some(
            state_dir.join("spin-up.json"),
        ))),
        files: Arc::new(paritasd::files::FileJobs::new(Some(
            state_dir.join("file-browser.json"),
        ))),
        snapshots: Arc::new(paritasd::snapshots::Book::new(Some(
            state_dir.join("snapshots.json"),
        ))),
        sums: Arc::new(paritasd::sums::Sums::new(Some(
            state_dir.join("checksums.json"),
        ))),
        trims: Arc::new(paritasd::cache::Trims::new(Some(
            state_dir.join("cache-trim.json"),
        ))),
        suspects: Arc::new(paritasd::suspect::Suspects::new(Some(
            state_dir.join("suspect.json"),
        ))),
        signatures: Arc::new(paritasd::elsewhere::Signatures::new(Some(
            state_dir.join("filesystems.json"),
        ))),
        docker: Arc::new(serve_docker()),
        vms: Arc::new(machines::serve_vms()),
        packages: Arc::new(machines::serve_packages()),
        wifi: Arc::new(remote::serve_wifi()),
        tailscale: Arc::new(remote::serve_tailscale()),
        remotes: Arc::new(remotes),
        allowlist: Arc::new(paritasd::allowlist::Allowlist::new(
            machines::managed().then(|| paritasd::allowlist::DEFAULT_CONFIG.into()),
        )),
        receiving: Arc::new(mirror::serve_receiving()),
        sending: Arc::new(mirror::serve_sending(state_dir.join("mirror-runs.json"))),
        acme: Arc::new(paritasd::acme::Acme::new(
            machines::managed().then(|| paritasd::acme::DEFAULT_CONFIG.into()),
        )),
        ups: Arc::new(ups::serve_ups()),
        sas: Arc::new(sas::serve_sas()),
        transfers: Arc::new(
            remote::serve_transfers().with_plans(state_dir.join("transfer-runs.json")),
        ),
        ..ServeOptions::default()
    };
    let warn = || {
        let notifier = Arc::clone(&options.notifier);
        move |subject: &str, body: &str| {
            notifier.notify(
                paritasd::notify::Level::Warning,
                subject.to_string(),
                body.to_string(),
            );
        }
    };
    options.docker.set_tell(warn());
    options
        .docker
        .updates
        .keep_in(state_dir.join("docker-updates.json"));
    {
        let notifier = Arc::clone(&options.notifier);
        options.docker.set_tell_info(move |subject, body| {
            notifier.notify(
                paritasd::notify::Level::Info,
                subject.to_string(),
                body.to_string(),
            );
        });
    }
    options.vms.set_tell(warn());
    if let Some(why) = paritasd::update::started_from_another() {
        warn()("The system came from another drive", &why);
    }
    {
        // Before anything is there to be reached, and for as long as the
        // program runs: the server's networks can change.
        let tell = |why: String| {
            warn()(
                "The allowlists are not in use",
                &format!("Who may reach the server is not limited as chosen: {why}"),
            );
        };
        options.allowlist.keep(true).map(tell);
        let (allowlist, tell) = (Arc::clone(&options.allowlist), warn());
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(10));
                if let Some(why) = allowlist.keep(false) {
                    tell("The allowlists are not in use", &why);
                }
            }
        });
    }
    // The installed packages, before anything waits for disks.
    if let Some(why) = options.packages.start() {
        warn()("Packages are not all in use", &why);
    }
    options.transfers.tidy();
    // Its programs are among them, and it helps with an array that is not
    // well: before that too.
    if let Some(why) = options.tailscale.start() {
        warn()("Tailscale did not start", &why);
    }
    if let Some(why) = options.ups.start() {
        warn()("The UPS is not watched", &why);
    }
    {
        // From now on, also while the array waits for its disks. For as long
        // as the program runs: also while it stops.
        let (ups, notifier) = (Arc::clone(&options.ups), Arc::clone(&options.notifier));
        std::thread::spawn(move || {
            ups.watch(&|| true, &mut |level, subject: &str, body: &str| {
                notifier.notify(level, subject.to_string(), body.to_string());
            });
        });
    }
    {
        let history = Arc::clone(&options.history);
        std::thread::spawn(move || history.watch());
    }
    let remotes = Arc::clone(&options.remotes);
    {
        // Whether or not the array runs.
        let (remotes, exit) = (Arc::clone(&remotes), Arc::clone(&exit));
        std::thread::spawn(move || {
            // By itself: the other one may wait for a computer that is gone.
            // Ended alone, or refused, the server leaves them as they are.
            while !(exit.load(std::sync::atomic::Ordering::SeqCst) && remotes.system_ends()) {
                std::thread::sleep(Duration::from_secs(1));
            }
            remotes.let_go();
        });
        let (remotes, notifier) = (Arc::clone(&options.remotes), Arc::clone(&options.notifier));
        std::thread::spawn(move || {
            loop {
                remotes.keep_up(&mut |level, subject: &str, body: &str| {
                    notifier.notify(level, subject.to_string(), body.to_string());
                });
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }
    {
        let (watch, notifier) = (
            Arc::clone(&options.certificate),
            Arc::clone(&options.notifier),
        );
        std::thread::spawn(move || {
            loop {
                let own = Path::new(paritasd::certificate::OWN);
                if let Some((urgent, subject, body)) = watch.look(own, paritasd::record::now()) {
                    use paritasd::notify::Level;
                    let level = if urgent { Level::Warning } else { Level::Info };
                    notifier.notify(level, subject, body);
                }
                std::thread::sleep(Duration::from_secs(60));
            }
        });
    }
    if let Some(q) = queues {
        options.queues = q;
    }
    if let Ok(url) = std::env::var("PARITAS_RELEASES_URL") {
        // For tests: a release list served elsewhere.
        options.releases_url = url;
    }
    options
        .notifier
        .set_fahrenheit(options.prefs.get().fahrenheit);
    paritasd::serve::announce_releases(&options);
    let notifier = options.notifier.clone();
    let changes = Arc::clone(&options.changes);
    // A new system that came up after an update keeps its place; the
    // previous one, started because it did not, puts itself back.
    #[cfg(target_os = "linux")]
    if let Some((alert, subject, body)) = paritasd::update::after_boot(&paritasd::stick::in_system(
        Path::new(paritasd::update::STICK_ROOT),
    )) {
        use paritasd::notify::Level;
        let level = if alert { Level::Alert } else { Level::Info };
        notifier.notify(level, subject, body);
    }
    #[cfg(target_os = "linux")]
    if let Some((subject, body)) = paritasd::update::sync_boot_options(&paritasd::stick::in_system(
        Path::new(paritasd::update::STICK_ROOT),
    )) {
        notifier.notify(paritasd::notify::Level::Warning, subject, body);
    }
    // A device that no driver runs: told of once.
    #[cfg(target_os = "linux")]
    if paritasd::system::managed() {
        let notifier = notifier.clone();
        let file = state_dir.join("no-driver-told.json");
        std::thread::spawn(move || {
            // Drivers are loaded as the devices are found, which may take a
            // while after a start.
            std::thread::sleep(Duration::from_secs(60));
            let hardware = paritasd::hardware::read();
            if let Some((subject, body)) =
                paritasd::hardware::undriven_news(&file, &hardware.without_driver)
            {
                notifier.notify(paritasd::notify::Level::Warning, subject, body);
            }
        });
    }
    let start = |first: bool, force: bool, devices: &[PathBuf]| {
        // Not after a crash: what uses the array waits for this.
        #[cfg(target_os = "linux")]
        let first = first && !paritasd::serve::devices_left();
        let find = Find {
            array,
            devices: devices.to_vec(),
            shares_file: Some(names_file.clone()),
        };
        if first && !wait.is_zero() {
            wait_for_members(&find, wait, Some(&changes)).map_err(|e| e.to_string())?;
        }
        #[cfg(target_os = "linux")]
        if first && paritasd::serve::recover_before_start(&find) {
            // The system restarts: nothing is started before it does.
            let asked = std::time::Instant::now();
            while !exit.load(std::sync::atomic::Ordering::SeqCst)
                && asked.elapsed() < Duration::from_secs(120)
            {
                std::thread::sleep(Duration::from_millis(200));
            }
            return Err("the system restarts, to use the settings restored"
                .to_string()
                .into());
        }
        if first && hold {
            let probes = probe_all(&devices_or_scan(devices.to_vec()).map_err(|e| e.to_string())?);
            let array = find.choose(&probes)?;
            let (inspection, _) = inspect(probes, array);
            let (gone, parity) = inspection
                .map(|i| (i.newly_missing(), i.assembly.superblock.has_parity()))
                .unwrap_or_default();
            if !gone.is_empty() {
                let why = held_message(&gone, parity);
                return Err(paritasd::serve::StartFailure::Held(why));
            }
        }
        let probes = probe_all(&devices_or_scan(devices.to_vec()).map_err(|e| e.to_string())?);
        let chosen = find.choose(&probes)?;
        let (started, notices) =
            start_found(chosen, devices.to_vec(), mode, Duration::ZERO, force, true)
                .map_err(|e| e.to_string())?;
        if chosen.is_none()
            && let Err(e) = paritasd::arrays::is_first(&names_file, &started.superblock())
        {
            eprintln!("the array's name was not kept: {e}");
        }
        for (level, subject, body) in notices {
            notifier.notify(level, subject, body);
        }
        report_health(&started);
        Ok(started)
    };
    let stopped = |served: Array| {
        println!("devices stopped");
        report_health(&served);
        stop_array(served).map_err(|e| e.to_string())
    };
    let mut meter: Option<(Vec<Member>, Meter, u64)> = None;
    daemon(
        &find,
        &options,
        &exit,
        !no_start,
        start,
        stopped,
        |event| match event {
            Event::Started {
                slot,
                device,
                bytes,
                emulated,
            } => println!(
                "{}: {} ({}){}",
                member_name(Member::Data(slot)),
                device.display(),
                human(bytes),
                if emulated {
                    ", emulated from parity"
                } else {
                    ""
                }
            ),
            Event::Step(step) if step.set_aside.is_some() => meter = None,
            Event::Step(step) => {
                let names: Vec<String> = step.members.iter().map(|&m| member_name(m)).collect();
                let label = format!(
                    "{} {}",
                    names.join(" + "),
                    state_words(&format!("{:?}", step.state).to_lowercase())
                );
                if meter.as_ref().is_none_or(|(m, ..)| *m != step.members) {
                    let m = Meter::new(label.clone()).for_the_journal();
                    meter = Some((step.members.clone(), m, step.from));
                }
                let (_, m, start) = meter.as_mut().unwrap();
                m.update(step.reached, step.total, *start, true);
                if step.done {
                    println!("{label}: done");
                    meter = None;
                }
            }
            Event::ShareMounted { name, point } => {
                println!("share {name}: mounted on {}", point.display())
            }
            Event::Mounted { slot, point } => {
                println!(
                    "{}: mounted on {}",
                    member_name(Member::Data(slot)),
                    point.display()
                )
            }
            Event::StopRefused(why) => {
                eprintln!("{why}; then press Ctrl-C again (or run `paritas stop`)")
            }
            Event::Error(e) => eprintln!("error: {e}"),
            Event::Note(line) => println!("{line}"),
            Event::Waiting => {
                println!("the array is stopped: `paritas start` starts it, Ctrl-C ends the server")
            }
        },
    )?;
    // Not before those that are gone are let go of: nobody else does it.
    if remotes.system_ends() {
        remotes.let_go();
    }
    println!("server ended");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn serve(
    _: &str,
    _: Option<u16>,
    _: (Duration, bool, bool),
    _: Option<PathBuf>,
    _: (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf),
    _: (Option<String>, Vec<PathBuf>),
    _: (Option<Duration>, paritasd::health::Limits),
) -> CmdResult {
    Err("serving the array devices needs Linux (ublk)".into())
}

fn report_health(array: &Array) {
    let h = array.health();
    match h.spare_redundancy {
        None if !array.superblock().has_parity() => println!(
            "health: data unavailable: a disk is missing, and there is no parity disk (put it \
             back to read what it holds)"
        ),
        None => println!(
            "health: data unavailable: more disks are missing than parity can cover \
             (put them back to read what they hold)"
        ),
        Some(0) if !array.superblock().has_parity() => {
            println!("health: unprotected: there is no parity disk");
        }
        Some(0) => println!("health: unprotected: another failure loses data"),
        Some(n) => println!("health: can survive {n} more disk failure(s)"),
    }
    for (m, n) in array.read_errors() {
        println!(
            "warning: {} had {n} read error(s), corrected from parity; check its health",
            member_name(m)
        );
    }
}

fn check(
    policy: &str,
    action: Option<&str>,
    (every, hours): (Option<u32>, Option<String>),
    array: Option<String>,
    devices: Vec<PathBuf>,
) -> CmdResult {
    let request = Request::ParityCheck {
        action: action.unwrap_or("start").into(),
        policy: Some(policy.into()),
        every_days: every,
        hours,
        array: array.clone(),
    };
    if let Some(response) = ask_server(&request)? {
        done(response)?;
        if action.is_none() {
            println!("`paritas status` shows its progress");
        }
        return Ok(());
    }
    if action.is_some() {
        return Err("paritas serve is not running: only it runs checks in the background".into());
    }
    let policy = match policy {
        "report" => CheckPolicy::Report,
        "rewrite" => CheckPolicy::RewriteParity,
        _ => CheckPolicy::Repair,
    };
    let started = start_array(array, devices)?;
    let mut meter = Meter::new("check");
    let report = started.check(policy, |done, total| meter.update(done, total, 0, true))?;
    if report.checked == 0 {
        println!("nothing could be checked: no parity disk is complete yet");
    } else {
        println!(
            "checked {}: {} mismatched byte(s)",
            human(report.checked),
            report.mismatched
        );
    }
    for (m, n) in &report.attributed {
        println!("  {n} attributed to {}", member_name(*m));
    }
    if report.unattributed > 0 {
        println!(
            "  {} could not be attributed to a single disk",
            report.unattributed
        );
    }
    if !report.skipped.is_empty() {
        println!(
            "  {} range(s) skipped: data disks there are unavailable",
            report.skipped.len()
        );
    }
    if policy == CheckPolicy::Report && report.mismatched > 0 {
        println!("run `paritas check --policy repair` to fix them");
    }
    stop_array(started)
}

/// Whether process `pid` is still running (not exited, nor a zombie).
fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/status")).is_ok_and(|s| {
        !s.lines()
            .any(|l| l.starts_with("State:") && l.contains('Z'))
    })
}

fn stop_cmd(exit: bool) -> CmdResult {
    let pid = match server_state()? {
        ServerState::Absent => return Err("paritas serve is not running".into()),
        ServerState::Stopped(s) if !exit => {
            return Err(format!(
                "the array is already stopped (paritas serve, process {}, waits to start it \
                 again: `paritas stop --exit` ends it)",
                s.pid
            )
            .into());
        }
        ServerState::Stopped(s) => s.pid,
        ServerState::Running(s) => s.pid,
    };
    done(ask_server(&Request::Stop { exit })?.ok_or("paritas serve stopped meanwhile")?)?;
    let asked = Instant::now();
    loop {
        if exit {
            // The array is stopped cleanly when the server exits.
            if !alive(pid) {
                break;
            }
        } else {
            match server_state()? {
                ServerState::Stopped(s) => match s.last_error {
                    Some(e) => return Err(format!("the array stopped with an error: {e}").into()),
                    None => break,
                },
                ServerState::Running(_) => {}
                ServerState::Absent => return Err("paritas serve ended meanwhile".into()),
            }
        }
        if asked.elapsed() > Duration::from_secs(300) {
            return Err(
                format!("paritas serve (process {pid}) has not stopped after 5 minutes").into(),
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("stopped");
    Ok(())
}

fn start_cmd(force: bool) -> CmdResult {
    match server_state()? {
        ServerState::Absent => {
            return Err("paritas serve is not running: start it (systemctl start paritas)".into());
        }
        ServerState::Running(s) => {
            return Err(format!("array {} is already running", s.array_uuid).into());
        }
        ServerState::Stopped(_) => {}
    }
    done(ask_server(&Request::Start { force })?.ok_or("paritas serve ended meanwhile")?)?;
    let asked = Instant::now();
    loop {
        match server_state()? {
            ServerState::Running(s) => {
                println!("started array {}", s.array_uuid);
                print_summary(&s.summary);
                return Ok(());
            }
            ServerState::Stopped(s) => {
                if let Some(e) = s.last_error {
                    return Err(format!("the array did not start: {e}").into());
                }
            }
            ServerState::Absent => return Err("paritas serve ended meanwhile".into()),
        }
        if asked.elapsed() > Duration::from_secs(600) {
            return Err("the array has not started after 10 minutes".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn detach(disk: &Path) -> CmdResult {
    let disk = std::path::absolute(disk)?;
    if let Some(response) = ask_server(&Request::Detach { disk: disk.clone() })? {
        return done(response);
    }
    println!("{}", paritasd::hotplug::spin_down_and_detach(&disk)?);
    Ok(())
}

fn format_cmd(disk: &str, filesystem: &str, erase: bool, encrypt: bool, yes: bool) -> CmdResult {
    let member = match paritasd::names::parse_member(disk)? {
        Member::Data(slot) => member_name(Member::Data(slot)),
        _ => return Err("only data disks hold filesystems".into()),
    };
    let Some(status) = server_status()? else {
        return Err("formatting needs the array served: start `paritas serve` first".into());
    };
    let Some(device) = status.device(&member) else {
        return Err(format!("{member} is not served").into());
    };
    if device.locked {
        return Err(format!(
            "{member} ({}) is encrypted and locked, and the server may be waiting for its passphrase: unlock \
             it (paritas unlock), or, to format it anyway, erase it first (paritas erase {})",
            device.path.display(),
            member.replace(' ', "")
        )
        .into());
    }
    if let Some(fs) = &device.filesystem {
        return Err(format!(
            "{member} ({}) already holds {fs}; to format it anyway, erase it first (paritas erase {})",
            device.path.display(),
            member.replace(' ', "")
        )
        .into());
    }
    if device.unknown_data && !erase {
        return Err(format!(
            "{member} ({}) is not empty: it holds data that is not known, which may be a damaged \
             filesystem. Pass --erase to format it all the same",
            device.path.display()
        )
        .into());
    }
    if !yes {
        use std::io::{BufRead, IsTerminal, Write};
        if !std::io::stdin().is_terminal() {
            return Err("not asking without a terminal: pass --yes to format".into());
        }
        let word = member.replace(' ', "");
        print!(
            "No filesystem was found on {member} ({}, {}){}. Formatting erases anything \
             else on it.\nType {word} to format it as {filesystem}: ",
            device.path.display(),
            human(device.bytes),
            if device.unknown_data {
                ", but it is not empty: it holds data that is not known"
            } else {
                ""
            }
        );
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if answer.trim() != word {
            return Err("not formatted".into());
        }
    }
    let req = Request::Format {
        member,
        filesystem: Some(filesystem.to_owned()),
        erase,
        encrypt: encrypt.then_some(true),
    };
    match ask_server(&req)? {
        Some(response) => done(response),
        None => Err("paritas serve stopped".into()),
    }
}

/// Has a disk's filesystem checked or repaired, and waits for it.
fn fsck_cmd(disk: &str, repair: bool, drop_log: bool) -> CmdResult {
    use paritasd::fscheck::Outcome;
    let member = member_name(parse_member(disk)?);
    match ask_server(&Request::CheckFilesystem {
        member: member.clone(),
        repair,
        drop_log,
    })? {
        Some(Response::Done(said)) => println!("{said}"),
        Some(other) => return done(other),
        None => return Err("this needs the array served: start `paritas serve` first".into()),
    }
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let ServerState::Running(s) = server_state()? else {
            return Err("the array stopped".into());
        };
        let check = s
            .devices
            .into_iter()
            .find(|d| d.name == member)
            .and_then(|d| d.fs_check)
            .ok_or("the server does not know of it any more")?;
        if check.ended.is_none() {
            continue;
        }
        for line in &check.said {
            println!("  {line}");
        }
        return match check.outcome {
            Some(Outcome::Clean | Outcome::Repaired) => {
                println!("{}", check.message);
                Ok(())
            }
            _ => Err(check.message.into()),
        };
    }
}

fn list_shares() -> Result<Vec<paritasd::shares::ShareStatus>, Box<dyn std::error::Error>> {
    match ask_server(&Request::Shares)? {
        Some(Response::Shares(s)) => Ok(s),
        Some(other) => done(other).map(|()| Vec::new()),
        None => Err("shares need the array served: start `paritas serve` first".into()),
    }
}

fn share_cmd(action: ShareCommand) -> CmdResult {
    use paritasd::shares::{Allocation, ShareConfig};
    match action {
        ShareCommand::Rename { name, to } => {
            let answer = ask_server(&Request::RenameShare { name, to })?;
            done(answer.ok_or("shares need the array served")?)
        }
        ShareCommand::Snapshots { name, take, remove } => share_snapshots(name, take, remove),
        ShareCommand::Bin {
            name,
            restore,
            empty,
        } => {
            let request = if empty {
                Request::EmptyRecycleBin { share: name }
            } else if !restore.is_empty() {
                Request::PutBackRecycled {
                    share: name,
                    items: restore,
                }
            } else {
                return Err(
                    "say what to do: --restore PATH... or --empty. What is in it is in the \
                     share's folder .recycle"
                        .into(),
                );
            };
            done(ask_server(&request)?.ok_or("shares need the array served")?)
        }
        ShareCommand::Doubles { clean } => doubles_cmd(clean),
        ShareCommand::Size { names } => {
            match ask_server(&Request::MeasureShares {
                shares: names.clone(),
            })? {
                Some(Response::Done(_)) => {}
                Some(other) => return done(other),
                None => return Err("shares need the array served".into()),
            }
            let shares = loop {
                std::thread::sleep(Duration::from_millis(500));
                let shares: Vec<_> = list_shares()?
                    .into_iter()
                    .filter(|s| names.is_empty() || names.contains(&s.config.name))
                    .collect();
                if !shares.iter().any(|s| s.counting) {
                    break shares;
                }
            };
            for s in shares {
                let Some(size) = s.size else {
                    println!("{:<20} not counted: the array stopped", s.config.name);
                    continue;
                };
                println!(
                    "{:<20} {:>10}  {} file(s)",
                    s.config.name,
                    human(size.bytes()),
                    size.files()
                );
                for h in &size.held {
                    println!(
                        "  {:<18} {:>10}  {} file(s)",
                        h.place,
                        human(h.bytes),
                        h.files
                    );
                }
                if size.unread > 0 {
                    println!("  {} folder(s) could not be read", size.unread);
                }
            }
            Ok(())
        }
        ShareCommand::List => {
            let shares = list_shares()?;
            if shares.is_empty() {
                println!("no shares yet: create one with `paritas share set <name>`");
            }
            for s in shares {
                let c = &s.config;
                let mut how = c.allocation.name().to_owned();
                if c.keep_together {
                    how.push_str(", keep together");
                }
                if c.min_free > 0 {
                    how.push_str(&format!(", leave {} free", human(c.min_free)));
                }
                if c.cache != paritasd::cache::CacheMode::No {
                    how.push_str(&format!(", cache {}", c.cache.name()));
                }
                let may = match (&c.pool, &c.disks) {
                    (Some(_), _) => "a pool".to_owned(),
                    (None, None) => "all disks".to_owned(),
                    (None, Some(d)) => {
                        let d: Vec<String> = d.iter().map(|n| n.to_string()).collect();
                        format!("disks {}", d.join(","))
                    }
                };
                let place = match (&s.mount_point, &s.space, &s.error) {
                    (Some(p), Some(space), _) => format!(
                        "{}, {} free of {}",
                        p.display(),
                        human(space.free),
                        human(space.bytes)
                    ),
                    (Some(p), None, _) => p.display().to_string(),
                    (None, _, Some(e)) => format!("not mounted: {e}"),
                    (None, _, None) => "not mounted".into(),
                };
                let on = if s.on_disks.is_empty() {
                    "on no disk yet".to_owned()
                } else {
                    format!("on {}", s.on_disks.join(", "))
                };
                let mut net = Vec::new();
                if c.smb.security != paritasd::exports::SmbSecurity::Off {
                    let mut smb = format!("SMB {}", c.smb.security.name());
                    if c.smb.hidden {
                        smb.push_str(", hidden");
                    }
                    if !c.smb.read.is_empty() {
                        smb.push_str(&format!(", read: {}", c.smb.read.join(",")));
                    }
                    if !c.smb.write.is_empty() {
                        smb.push_str(&format!(", write: {}", c.smb.write.join(",")));
                    }
                    if c.smb.takes_time_machine() {
                        smb.push_str(", for Time Machine");
                    }
                    net.push(smb);
                }
                if !c.nfs.hosts.trim().is_empty() {
                    net.push(format!(
                        "NFS to {}{}",
                        c.nfs.hosts,
                        if c.nfs.read_only { ", read-only" } else { "" }
                    ));
                }
                if net.is_empty() {
                    net.push("not shared over the network".into());
                }
                println!("{}", c.name);
                println!("  {place}");
                println!("  {how}; may use {may}; {on}");
                println!("  {}", net.join("; "));
                for w in &s.warnings {
                    println!("  warning: {w}");
                }
                if !s.configured {
                    println!("  (found on the disks; default settings)");
                }
            }
            Ok(())
        }
        ShareCommand::Gather { name } => empty::gather(name),
        ShareCommand::Set {
            name,
            allocation,
            keep_together,
            min_free,
            disks,
            array,
            pool,
            cache,
            smb,
            smb_hidden,
            smb_read,
            smb_write,
            recycle,
            snapshots,
            time_machine,
            nfs,
            nfs_read_only,
        } => {
            paritasd::shares::check_name(&name)?;
            let mut config = list_shares()?
                .into_iter()
                .find(|s| s.config.name == name)
                .map_or_else(
                    || ShareConfig {
                        name: name.clone(),
                        ..ShareConfig::default()
                    },
                    |s| s.config,
                );
            if let Some(a) = allocation {
                config.allocation = Allocation::parse(&a)?;
            }
            if let Some(k) = keep_together {
                config.keep_together = k;
            }
            if let Some(m) = min_free {
                config.min_free = parse_size(&m)?;
            }
            if let Some(c) = cache {
                config.cache = paritasd::cache::CacheMode::parse(&c)?;
            }
            if let Some(a) = array {
                (config.array, config.pool) = (Some(a), None);
            }
            match pool.as_deref() {
                None => {}
                Some("none") => config.pool = None,
                Some(name) => config.pool = Some(name.to_owned()),
            }
            if let Some(d) = disks {
                config.disks = if d.trim() == "all" {
                    None
                } else {
                    Some(
                        d.split(',')
                            .map(|n| {
                                let n = n.trim();
                                let n = n.strip_prefix("disk").unwrap_or(n);
                                n.parse::<usize>()
                                    .ok()
                                    .filter(|&n| n >= 1)
                                    .ok_or_else(|| format!("{n:?} is not a disk number"))
                            })
                            .collect::<Result<_, _>>()?,
                    )
                };
            }
            let users = |list: &str| -> Vec<String> {
                list.split([',', ' '])
                    .filter(|u| !u.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            if let Some(s) = smb {
                config.smb.security = paritasd::exports::SmbSecurity::parse(&s)?;
            }
            if let Some(h) = smb_hidden {
                config.smb.hidden = h;
            }
            if let Some(r) = smb_read {
                config.smb.read = users(&r);
            }
            if let Some(w) = smb_write {
                config.smb.write = users(&w);
            }
            if let Some(s) = snapshots {
                config.snapshots = parse_snapshots(&s)?;
            }
            if let Some(r) = recycle {
                config.smb.recycle_days = match r.trim() {
                    "off" => 0,
                    days => days
                        .parse()
                        .map_err(|_| format!("{days:?} is not a number of days, nor off"))?,
                };
            }
            if let Some(t) = time_machine {
                let smb = &mut config.smb;
                (smb.time_machine, smb.time_machine_gib) = match t.trim() {
                    "off" => (false, 0),
                    "on" => (true, 0),
                    gib => {
                        let gib = gib.parse().ok().filter(|n| *n > 0);
                        let gib = gib.ok_or(format!("{t:?} is not a size in GiB, on or off"))?;
                        (true, gib)
                    }
                };
            }
            if let Some(n) = nfs {
                config.nfs.hosts = if n.trim() == "off" {
                    String::new()
                } else {
                    n.split([',', ' '])
                        .filter(|h| !h.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                };
            }
            if let Some(r) = nfs_read_only {
                config.nfs.read_only = r;
            }
            match ask_server(&Request::SaveShare { config })? {
                Some(r) => done(r),
                None => Err("paritas serve stopped".into()),
            }
        }
        ShareCommand::Remove { name, delete_files } => {
            match ask_server(&Request::RemoveShare { name, delete_files })? {
                Some(r) => done(r),
                None => Err("shares need the array served: start `paritas serve` first".into()),
            }
        }
    }
}

fn print_logs(kept: &[paritasd::logs::LogFile]) {
    if kept.is_empty() {
        println!(
            "no logs are kept: on Paritas OS each boot's are on the stick, in {}",
            paritasd::logs::DIR
        );
        return;
    }
    println!("{:<34} {:<24} {:>9}  WHAT", "LOG", "BOOT STARTED", "SIZE");
    for l in kept {
        println!(
            "{:<34} {:<24} {:>9}  {}",
            l.name,
            l.boot,
            paritasd::notify::human_bytes(l.bytes),
            if l.whole {
                "the whole log, kept at shutdown"
            } else if l.this_boot {
                "this boot's warnings and errors so far"
            } else {
                "warnings and errors only: it ended without a shutdown (a power cut, a hang)"
            }
        );
    }
    println!(
        "`paritas system logs NAME` prints one (`last`: the newest of an earlier boot); \
         `journalctl -b` shows all of this boot's"
    );
}

/// A secret typed once, or a line of standard input.
fn read_secret(stdin: bool, prompt: &str) -> Result<String, Box<dyn std::error::Error>> {
    if stdin {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).to_owned());
    }
    Ok(rpassword::prompt_password(prompt)?)
}

fn read_new_password(stdin: bool, whose: &str) -> Result<String, Box<dyn std::error::Error>> {
    if stdin {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).to_owned());
    }
    let first = rpassword::prompt_password(format!("Password for {whose}: "))?;
    let again = rpassword::prompt_password("Again: ")?;
    if first != again {
        return Err("the passwords differ".into());
    }
    Ok(first)
}

/// Shows the logins kept beside `password_file`, or gives `name` one.
fn user_web(
    password_file: &Path,
    name: Option<&str>,
    role: Option<&str>,
    new_password: bool,
    stdin: bool,
) -> CmdResult {
    use paritasd::web_users::{Role, WebUsers, change, file_beside, forget};
    let file = file_beside(password_file);
    let all = WebUsers::load(&file)?;
    let Some(name) = name else {
        if all.users.is_empty() {
            println!("nobody has a login of their own; the web password is the administrator's");
        }
        for u in all.infos() {
            let codes = if u.two_step { "  two-step login" } else { "" };
            println!("{:<20} {:<14}{codes}", u.name, u.role.name());
        }
        return Ok(());
    };
    let Some(role) = role else {
        let had = forget(&file, name)?;
        println!(
            "{name} {} on the web page",
            if had {
                "has no login any more"
            } else {
                "had no login"
            }
        );
        return Ok(());
    };
    let role = Role::parse(role)?;
    if all.get(name).is_none() && !paritas_users()?.iter().any(|u| u == name) {
        return Err(format!("there is no user {name}: add them with `paritas user add`").into());
    }
    let hash = if new_password || stdin || all.get(name).is_none() {
        let password = read_new_password(stdin, name)?;
        paritas_web::auth::check_new_password(&password)?;
        Some(paritas_web::auth::hash_password(&password)?)
    } else {
        None
    };
    change(&file, |all| all.put(name, role, hash))?;
    println!("{name} can log in to the web page as {}", role.name());
    Ok(())
}

/// The users of the shares: from the server if it runs, or this system.
fn paritas_users() -> Result<Vec<String>, Box<dyn std::error::Error>> {
    match ask_server(&Request::Users)? {
        Some(Response::Users(users)) => Ok(users),
        Some(Response::Error(why)) => Err(why.into()),
        Some(_) => Err("the server gave another answer".into()),
        #[cfg(target_os = "linux")]
        None => Ok(paritasd::users::list()?),
        #[cfg(not(target_os = "linux"))]
        None => Err("users are Linux's only".into()),
    }
}

fn user_cmd(action: UserCommand) -> CmdResult {
    if let UserCommand::Web {
        name,
        role,
        new_password,
        stdin,
        password_file,
        ..
    } = &action
    {
        return user_web(
            password_file,
            name.as_deref(),
            role.as_deref(),
            *new_password,
            *stdin,
        );
    }
    // Through the server if it runs, so that it can update the shares;
    // otherwise directly.
    let request = match &action {
        UserCommand::List => Request::Users,
        UserCommand::Add { name, stdin } => {
            paritasd::exports::check_user_name(name)?;
            Request::AddUser {
                name: name.clone(),
                password: read_new_password(*stdin, name)?,
            }
        }
        UserCommand::Password { name, stdin } => Request::SetPassword {
            name: name.clone(),
            password: read_new_password(*stdin, name)?,
        },
        UserCommand::Remove { name } => Request::RemoveUser { name: name.clone() },
        UserCommand::Shares {
            share: None,
            off: false,
        } => Request::UserShares,
        UserCommand::Shares { share, .. } => Request::SetUserShares {
            share: share.clone(),
        },
        UserCommand::Web { .. } => unreachable!("done above"),
    };
    match ask_server(&request)? {
        Some(Response::Users(users)) => {
            print_users(&users);
            Ok(())
        }
        Some(Response::UserShares(share)) => {
            print_user_shares(share.as_deref());
            Ok(())
        }
        Some(other) => done(other),
        None => user_local(request),
    }
}

fn print_user_shares(share: Option<&str>) {
    match share {
        Some(s) => println!(
            "each user has an SMB share of their own: a folder named after them in share {s}"
        ),
        None => println!(
            "users have no share of their own (`paritas user shares --in <share>` gives them one)"
        ),
    }
}

fn print_users(users: &[String]) {
    if users.is_empty() {
        println!("no users yet: add one with `paritas user add <name>`");
    }
    for u in users {
        println!("{u}");
    }
}

#[cfg(target_os = "linux")]
fn user_local(request: Request) -> CmdResult {
    use paritasd::users;
    let message = match request {
        Request::Users => {
            print_users(&users::list()?);
            return Ok(());
        }
        Request::AddUser { name, password } => {
            users::add(&name, &password)?;
            format!("user {name} added")
        }
        Request::SetPassword { name, password } => {
            users::set_password(&name, &password)?;
            format!("password of {name} changed")
        }
        Request::RemoveUser { name } => {
            users::remove(&name)?;
            // Take them off the shares' lists, as the server would.
            let path = Path::new(paritasd::shares::DEFAULT_CONFIG);
            let mut file = paritasd::shares::SharesFile::load(path)?;
            for share in &mut file.shares {
                share.smb.read.retain(|u| u != &name);
                share.smb.write.retain(|u| u != &name);
            }
            if path.exists() {
                file.save(path)?;
            }
            format!("user {name} removed")
        }
        Request::UserShares => {
            let path = Path::new(paritasd::shares::DEFAULT_CONFIG);
            print_user_shares(
                paritasd::shares::SharesFile::load(path)?
                    .user_shares
                    .as_deref(),
            );
            return Ok(());
        }
        Request::SetUserShares { share } => {
            if let Some(name) = &share {
                paritasd::shares::check_name(name)?;
            }
            let path = Path::new(paritasd::shares::DEFAULT_CONFIG);
            let mut file = paritasd::shares::SharesFile::load(path)?;
            file.user_shares = share.clone();
            file.save(path)?;
            match share {
                Some(name) => format!(
                    "each user will have a share of their own, a folder in share {name}, once \
                     `paritas serve` runs"
                ),
                None => "users have no share of their own".into(),
            }
        }
        _ => unreachable!("user requests only"),
    };
    println!("{message}");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn user_local(_: Request) -> CmdResult {
    Err("users need Linux".into())
}

/// `paritas swap MEMBER DISK`, or with neither, `--cancel`.
fn swap_cmd(change: Option<(String, PathBuf)>, erase: bool, array: Option<String>) -> CmdResult {
    let request = match change {
        None => Request::CancelChange { array },
        Some((member, disk)) => Request::ChangeDisk {
            member,
            disk: std::path::absolute(disk)?,
            erase,
        },
    };
    done(machines::ask(request)?)
}

/// `paritas grow DISK`.
fn grow_cmd(member: String, cancel: bool) -> CmdResult {
    done(machines::ask(Request::Grow { member, cancel })?)
}

/// `paritas lost --checked DISK`.
fn lost_checked(member: String) -> CmdResult {
    match ask_server(&Request::CheckedSuspect { member })? {
        Some(r) => done(r),
        None => Err("paritas serve is not running: it keeps what was rebuilt".into()),
    }
}

/// `paritas lost`.
fn lost_cmd() -> CmdResult {
    let Some(status) = server_status()? else {
        return Err("the array is not running under paritas serve".into());
    };
    let mut any = false;
    for m in &status.members {
        if !m.suspect.is_empty() {
            any = true;
            let bytes: u64 = m.suspect.iter().map(|[a, b]| b - a).sum();
            println!(
                "{}: {} rebuilt from parity a crash left in doubt: it may be wrong",
                capitalise_first(&m.name),
                human(bytes)
            );
            for [a, b] in &m.suspect {
                println!("  bytes {a}..{b}");
            }
            let device = status.devices.iter().find(|d| d.name == m.name);
            match device.and_then(|d| d.mount_point.clone()) {
                Some(mount) => match paritasd::damage::files_using(&mount, &m.suspect) {
                    Ok(files) if files.is_empty() => {
                        println!("  no file uses them (free space, or filesystem metadata)")
                    }
                    Ok(files) => {
                        println!("  files using them (compare them with a backup):");
                        for f in files {
                            println!("    {}", f.display());
                        }
                    }
                    Err(e) => println!("  which files use them is not known: {e}"),
                },
                None => {
                    println!("  which files use them is not known: its filesystem is not mounted")
                }
            }
            println!(
                "  once checked: paritas lost --checked {}",
                m.name.replace(' ', "")
            );
        }
        if m.lost.is_empty() {
            continue;
        }
        any = true;
        let bytes: u64 = m.lost.iter().map(|[a, b]| b - a).sum();
        println!("{}: {} lost", capitalise_first(&m.name), human(bytes));
        for [a, b] in &m.lost {
            println!("  bytes {a}..{b}");
        }
        let device = status.devices.iter().find(|d| d.name == m.name);
        match device.and_then(|d| d.mount_point.clone()) {
            Some(mount) => match paritasd::damage::files_using(&mount, &m.lost) {
                Ok(files) if files.is_empty() => {
                    println!("  no file uses them (free space, or filesystem metadata)")
                }
                Ok(files) => {
                    println!("  files using them (they read with an error until rewritten):");
                    for f in files {
                        println!("    {}", f.display());
                    }
                }
                Err(e) => println!("  which files use them is not known: {e}"),
            },
            None => println!("  which files use them is not known: its filesystem is not mounted"),
        }
    }
    if !any {
        println!("nothing is lost");
    }
    Ok(())
}

fn print_stick(s: &paritasd::stick::StickStatus) {
    if !s.present {
        println!("this system did not start from a Paritas USB stick");
        return;
    }
    match &s.device {
        Some(d) => println!(
            "stick      {d}{}, {} free of {}",
            if s.read_only {
                " (read-only: settings cannot be saved)"
            } else {
                ""
            },
            human(s.free),
            human(s.bytes)
        ),
        None => println!("stick      not mounted: settings cannot be saved"),
    }
    if let Some(n) = s.io_errors {
        println!("errors     {n} I/O error(s) since boot");
    }
    if let Some(w) = s.written {
        println!("written    {} since boot", human(w));
    }
    if let Some(c) = &s.copy {
        println!(
            "copy       {}: {}",
            c.disk,
            match (&c.finished, &c.problem) {
                (None, _) => format!(
                    "{} ({}%)",
                    c.doing,
                    (c.done * 100).checked_div(c.total).unwrap_or(0)
                ),
                (Some(at), None) => format!("ready to start from, made {}", ago(*at)),
                (Some(at), Some(why)) => format!("not made, {}: {why}", ago(*at)),
            }
        );
    }
    if s.backups.is_empty() {
        println!("backups    none on the array yet");
    }
    for b in &s.backups {
        println!(
            "backup     {} ({}, {}{})",
            b.path.display(),
            ago(b.time),
            human(b.bytes),
            match b.copies.len() {
                0 => String::new(),
                n => format!(", and {n} copy(ies) on other disks"),
            }
        );
    }
    if s.unconfigured && !s.backups.is_empty() {
        println!(
            "\nThis stick has no settings of its own yet. To restore the newest backup's: \
             paritas system restore"
        );
    }
}

/// Puts a backup's settings on the stick (see `paritas system restore`).
/// `paritas system update`.
fn update(action: Option<UpdateCommand>) -> CmdResult {
    use paritasd::update::UpdateStatus;
    let status = || -> Result<UpdateStatus, Box<dyn std::error::Error>> {
        match ask_server(&Request::Update)? {
            Some(Response::Update(s)) => Ok(s),
            Some(Response::Error(e)) => Err(e.into()),
            Some(_) => Err("unexpected answer from paritas serve".into()),
            None => Err("paritas serve is not running: updates are made through it".into()),
        }
    };
    let s = status()?;
    match action {
        None => {
            print_update(&s);
            if s.unsupported.is_some() {
                return Ok(());
            }
            match ask_server(&Request::UpdateReleases)? {
                Some(Response::Releases(list)) => print_releases(&list),
                Some(Response::Error(e)) => println!("\nreleases   {e}"),
                _ => {}
            }
            Ok(())
        }
        Some(UpdateCommand::Rollback) => match ask_server(&Request::RollBackUpdate)? {
            Some(r) => done(r),
            None => Err("paritas serve is not running".into()),
        },
        Some(UpdateCommand::Install {
            version,
            file,
            allow_unsigned,
            restart,
        }) => {
            if let Some(why) = &s.unsupported {
                return Err(why.clone().into());
            }
            let version = match (version, &file) {
                (Some(v), _) => Some(v),
                (None, Some(_)) => None,
                (None, None) => {
                    let list = match ask_server(&Request::UpdateReleases)? {
                        Some(Response::Releases(l)) => l,
                        Some(Response::Error(e)) => return Err(e.into()),
                        _ => return Err("unexpected answer from paritas serve".into()),
                    };
                    Some(newest_of(&list, &s.running)?)
                }
            };
            let file = file
                .map(|f| std::path::absolute(&f).map_err(|e| format!("{}: {e}", f.display())))
                .transpose()?;
            if allow_unsigned {
                eprintln!(
                    "warning: an unsigned system is not checked to come from the Paritas project: \
                     install one only from a source you trust. It is marked as modified, and \
                     problems with it cannot be supported."
                );
            }
            match ask_server(&Request::InstallUpdate {
                version,
                file,
                allow_unsigned,
            })? {
                Some(Response::Done(m)) => eprintln!("{m}"),
                Some(Response::Error(e)) => return Err(e.into()),
                _ => return Err("unexpected answer from paritas serve".into()),
            }
            // Follow it until it ends; it goes on if this is interrupted.
            let mut last = String::new();
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let Some(job) = status()?.job else { continue };
                let line = match job.total {
                    0 => job.phase.clone(),
                    t => format!(
                        "{} {:.0}% of {}",
                        job.phase,
                        job.done as f64 * 100.0 / t as f64,
                        human(t)
                    ),
                };
                if line != last {
                    eprint!("\r{line:<40}");
                    last = line;
                }
                if !job.running() {
                    eprintln!();
                    let message = job.message.unwrap_or_default();
                    if job.phase == "failed" {
                        return Err(message.into());
                    }
                    println!("{message}");
                    break;
                }
            }
            if restart {
                println!("restarting");
                let out = std::process::Command::new("systemctl")
                    .arg("reboot")
                    .status()?;
                if !out.success() {
                    return Err("systemctl reboot failed".into());
                }
            }
            Ok(())
        }
    }
}

fn print_update(s: &paritasd::update::UpdateStatus) {
    if let Some(why) = &s.unsupported {
        println!("running    {}", s.running.as_str().if_empty_then("unknown"));
        println!("updates    {why}");
        return;
    }
    let from = if s.booted_from == paritasd::update::PREVIOUS {
        " (the previous version, chosen at boot)"
    } else {
        ""
    };
    let modified = |unsigned: bool| {
        if unsigned {
            ", unsigned: a modified system"
        } else {
            ""
        }
    };
    println!(
        "running    {}{from}{}",
        s.running,
        modified(s.running_unsigned)
    );
    if let Some(v) = &s.installed {
        if s.restart_needed {
            println!(
                "next start {v} (installed: restart to use it{})",
                modified(s.installed_unsigned)
            );
        }
    }
    println!(
        "previous   {}",
        s.previous
            .as_deref()
            .map_or("none kept".to_string(), |v| format!(
                "{v}, kept on the stick to start instead"
            ))
    );
    println!("stick      {} free of {}", human(s.free), human(s.bytes));
    if let Some(j) = &s.job {
        match j.phase.as_str() {
            "done" | "failed" => println!(
                "last       {} {}: {}",
                j.what,
                j.phase,
                j.message.as_deref().unwrap_or("")
            ),
            phase => println!("updating   {} ({phase})", j.what),
        }
    }
}

fn print_releases(list: &[paritasd::update::Release]) {
    if list.is_empty() {
        println!("\nreleases   none published");
        return;
    }
    println!("\nRELEASE          PUBLISHED   NOTE");
    for r in list.iter().take(10) {
        let mut note = Vec::new();
        if r.newer {
            note.push("newer");
        }
        if r.prerelease {
            note.push("test release");
        }
        if r.zip_url.is_none() {
            note.push("no zip to install");
        }
        println!(
            "{:<16} {:<11} {}",
            r.version,
            r.published.get(..10).unwrap_or(""),
            note.join(", ")
        );
    }
}

trait IfEmptyThen {
    fn if_empty_then<'a>(&'a self, other: &'a str) -> &'a str;
}

impl IfEmptyThen for str {
    fn if_empty_then<'a>(&'a self, other: &'a str) -> &'a str {
        if self.is_empty() { other } else { self }
    }
}

fn restore_stick(file: Option<PathBuf>, parts: Vec<paritasd::stick::Part>, yes: bool) -> CmdResult {
    use paritasd::system;
    let (path, about) = match file {
        Some(f) => {
            let path = std::fs::canonicalize(&f).map_err(|e| format!("{}: {e}", f.display()))?;
            (path, String::new())
        }
        None => {
            let s = match ask_server(&Request::Stick)? {
                Some(Response::Stick(s)) => s,
                Some(other) => return done(other),
                None => paritasd::stick::status(Some(Path::new(paritasd::fs::DEFAULT_MOUNT_ROOT))),
            };
            let Some(b) = s.backups.first() else {
                return Err(
                    "no backup was found on the array's disks: give the backup's file".into(),
                );
            };
            (b.path.clone(), format!(", made {}", ago(b.time)))
        }
    };
    if !yes {
        use std::io::{BufRead, IsTerminal, Write};
        if !std::io::stdin().is_terminal() {
            return Err("not asking without a terminal: pass --yes to restore".into());
        }
        print!(
            "This replaces {} on the USB stick with those of {}{about}.\nType restore to go on: ",
            if parts.is_empty() {
                "every setting (shares, users and passwords, network, notifications)".to_string()
            } else {
                let names: Vec<&str> = parts.iter().map(|p| p.name()).collect();
                format!("the settings for {}", names.join(", "))
            },
            path.display()
        );
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        if line.trim() != "restore" {
            return Err("not restored".into());
        }
    }
    match ask_server(&Request::RestoreStick {
        path: path.clone(),
        parts: parts.clone(),
    })? {
        Some(r) => done(r),
        None => {
            // No server: done here, as the system sees the stick.
            if !Path::new(system::RELEASE).exists() {
                return Err("this system did not start from a Paritas USB stick".into());
            }
            let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let r = paritasd::stick::restore_parts(&data, Path::new(system::STICK), &parts)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            println!(
                "the stick's settings were restored from {} ({} file(s) written, {} removed): \
                 restart the system to use them",
                path.display(),
                r.written,
                r.removed
            );
            Ok(())
        }
    }
}

fn system_cmd(action: SystemCommand) -> CmdResult {
    use paritasd::system::{self, Network, SystemInfo};
    // The settings now, through the server if it runs.
    let info = || -> Result<SystemInfo, Box<dyn std::error::Error>> {
        match ask_server(&Request::System)? {
            Some(Response::System(info)) => Ok(info),
            Some(Response::Error(why)) => Err(why.into()),
            Some(_) => Err("unexpected answer from paritas serve".into()),
            None => system_local_info(),
        }
    };
    let request = match action {
        SystemCommand::Show => {
            print_system(&info()?);
            return Ok(());
        }
        SystemCommand::Logs { log } => {
            let dir = Path::new(paritasd::logs::DIR);
            let kept = paritasd::logs::list(dir);
            match log {
                None => print_logs(&kept),
                Some(name) => {
                    let name = if name == "last" {
                        kept.iter()
                            .find(|l| !l.this_boot)
                            .ok_or("no logs of an earlier boot are kept")?
                            .name
                            .clone()
                    } else {
                        name
                    };
                    print!("{}", paritasd::logs::read_text(dir, &name)?);
                }
            }
            return Ok(());
        }
        SystemCommand::CopyStick { disk, confirm } => return erase::copy_stick_cmd(disk, confirm),
        SystemCommand::Stick => {
            let s = match ask_server(&Request::Stick)? {
                Some(Response::Stick(s)) => s,
                Some(other) => return done(other),
                None => paritasd::stick::status(Some(Path::new(paritasd::fs::DEFAULT_MOUNT_ROOT))),
            };
            print_stick(&s);
            return Ok(());
        }
        SystemCommand::Diagnostics { to, hide } => {
            let socket = SOCKET.get().expect("set at start");
            let backend = paritas_web::SocketBackend::new(socket.clone());
            let text = paritas_web::diagnostics::report(&backend, &hide);
            match to {
                Some(file) if file.as_os_str() != "-" => {
                    std::fs::write(&file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
                    println!(
                        "wrote {} ({}): read it through before posting it",
                        file.display(),
                        human(text.len() as u64)
                    );
                }
                _ => print!("{text}"),
            }
            return Ok(());
        }
        SystemCommand::Backup { to: Some(file) } => {
            let data = paritasd::stick::archive(Path::new(system::STICK), "config")
                .map_err(|e| format!("{}: {e}", system::STICK))?;
            if file.as_os_str() == "-" {
                use std::io::Write;
                std::io::stdout().write_all(&data)?;
            } else {
                std::fs::write(&file, &data).map_err(|e| format!("{}: {e}", file.display()))?;
                println!("wrote {} ({})", file.display(), human(data.len() as u64));
            }
            return Ok(());
        }
        SystemCommand::Restore { file, only, yes } => {
            let parts = only
                .iter()
                .map(|p| paritasd::stick::Part::parse(p.trim()))
                .collect::<Result<Vec<_>, _>>()?;
            return restore_stick(file, parts, yes);
        }
        SystemCommand::Update { action } => return update(action),
        SystemCommand::Backup { to: None } => {
            return match ask_server(&Request::BackupStick)? {
                Some(r) => done(r),
                None => Err(
                    "paritas serve is not running: backups go to the running array \
                             (or give --to FILE)"
                        .into(),
                ),
            };
        }
        SystemCommand::Set {
            hostname,
            timezone,
            time_servers,
            kernel_options,
            dhcp,
            address,
            interface,
            gateway,
            dns,
            vlan,
            ssh_keys,
        } => {
            let mut settings = info()?.settings;
            if let Some(h) = hostname {
                settings.hostname = h;
            }
            if let Some(t) = time_servers {
                settings.time_servers = match t.trim() {
                    "default" | "" => Vec::new(),
                    list => list
                        .split([',', ' '])
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect(),
                };
            }
            if let Some(t) = timezone {
                settings.timezone = t;
            }
            if let Some(o) = kernel_options {
                settings.kernel_options = if o.trim() == "none" { String::new() } else { o };
            }
            if dhcp {
                settings.network.main = Network::Dhcp;
            }
            if let (Some(address), Some(interface)) = (address, interface) {
                settings.network.main = Network::Static {
                    interface,
                    address,
                    gateway,
                    dns: dns.unwrap_or_default(),
                };
            }
            if !vlan.is_empty() {
                let given = vlan.iter().filter(|v| *v != "none");
                settings.network.vlans = given
                    .map(|v| system::Vlan::parse(v))
                    .collect::<Result<_, _>>()?;
            }
            if let Some(path) = ssh_keys {
                let text = if path == Path::new("-") {
                    std::io::read_to_string(std::io::stdin())?
                } else {
                    std::fs::read_to_string(&path)
                        .map_err(|e| format!("{}: {e}", path.display()))?
                };
                settings.ssh_keys = system::keys_in(&text);
            }
            system::check(&mut settings)?;
            Request::SetSystem { settings }
        }
        SystemCommand::RootPassword { stdin } => Request::SetRootPassword {
            password: read_new_password(stdin, "root")?,
        },
        SystemCommand::ConfirmNetwork => Request::ConfirmNetwork,
        SystemCommand::RevertNetwork => Request::RevertNetwork,
    };
    match ask_server(&request)? {
        Some(response) => done(response),
        None => system_local(request),
    }
}

fn print_system(info: &paritasd::system::SystemInfo) {
    use paritasd::system::Network;
    let s = &info.settings;
    match &info.version {
        Some(v) if info.managed => println!("Paritas OS {v}"),
        _ => println!("not the Paritas OS: settings are shown, not changed here"),
    }
    println!("host name:  {}", s.hostname);
    println!("time zone:  {}", s.timezone);
    if !s.time_servers.is_empty() {
        println!("time from:  {}", s.time_servers.join(", "));
    }
    if let Some(state) = info.kernel_options_state {
        use paritasd::update::OptionsState;
        println!(
            "kernel:     {} ({})",
            s.kernel_options,
            match state {
                OptionsState::InUse => "in use",
                OptionsState::NextStart => "from the next start on",
                OptionsState::LeftOut => "left out: the system did not come up with them",
            }
        );
    }
    match &s.network.main {
        Network::Dhcp => println!("network:    DHCP on every wired interface"),
        Network::Static {
            interface,
            address,
            gateway,
            dns,
        } => {
            println!("network:    {address} on {interface}");
            if let Some(g) = gateway {
                println!("gateway:    {g}");
            }
            if !dns.is_empty() {
                println!("DNS:        {}", dns.join(", "));
            }
        }
    }
    for v in &s.network.vlans {
        use paritasd::system::VlanAddress;
        let address = match &v.address {
            VlanAddress::None => "no address".to_string(),
            VlanAddress::Dhcp => "DHCP".to_string(),
            VlanAddress::Static {
                address,
                gateway,
                dns,
            } => {
                let mut words = address.clone();
                if let Some(g) = gateway {
                    words += &format!(", gateway {g}");
                }
                if !dns.is_empty() {
                    words += &format!(", DNS {}", dns.join(" "));
                }
                words
            }
        };
        println!("VLAN {:<6} on {}: {address}", v.id, v.interface);
    }
    if let Some(p) = &info.pending_network {
        let left = if p.until == 0 {
            "at the server's next start or the next boot".to_string()
        } else {
            format!("in {} s", p.until.saturating_sub(info.time))
        };
        println!(
            "  waiting to be confirmed: undone {left} (paritas system confirm-network keeps it)"
        );
    }
    for i in &info.interfaces {
        let link = if i.up { "up" } else { "down" };
        let addrs = if i.addresses.is_empty() {
            "no address".to_string()
        } else {
            i.addresses.join(", ")
        };
        println!("  {:<12} {}  {link:<4}  {addrs}", i.name, i.mac);
    }
    println!(
        "root:       {}",
        if info.root_password_set {
            "password set"
        } else {
            "no password: the console logs in without one"
        }
    );
    println!("SSH keys:   {}", s.ssh_keys.len());
    for k in &s.ssh_keys {
        let mut parts = k.split_whitespace();
        let kind = parts.next().unwrap_or("");
        let comment: Vec<&str> = parts.skip(1).collect();
        println!("  {kind} {}", comment.join(" "));
    }
}

#[cfg(target_os = "linux")]
fn system_local_info() -> Result<paritasd::system::SystemInfo, Box<dyn std::error::Error>> {
    Ok(paritasd::system::info())
}

#[cfg(not(target_os = "linux"))]
fn system_local_info() -> Result<paritasd::system::SystemInfo, Box<dyn std::error::Error>> {
    Err("system settings need Linux".into())
}

#[cfg(target_os = "linux")]
fn system_local(request: Request) -> CmdResult {
    let message = match request {
        Request::SetSystem { settings } => {
            let done = paritasd::system::apply(settings)?;
            // No server here to undo it in two minutes: the next start or
            // boot does.
            done.replace(
                &format!(
                    "within {} seconds, from wherever the server can be reached, or it is undone",
                    paritasd::system::CONFIRM_SECS
                ),
                "with `paritas system confirm-network`, or it is undone at the server's next start or the next boot",
            )
        }
        Request::ConfirmNetwork => paritasd::system::confirm_network()?,
        Request::RevertNetwork => paritasd::system::revert_network()?,
        Request::SetRootPassword { password } => {
            paritasd::system::set_root_password(&password)?;
            "root's password set".into()
        }
        _ => unreachable!("system requests only"),
    };
    println!("{message}");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn system_local(_: Request) -> CmdResult {
    Err("system settings need Linux".into())
}

/// What `paritas spin-up` changes.
#[derive(clap::Args)]
struct SpinUpChange {
    /// How many disks may spin up at a time (1: one after another), or "all".
    #[arg(long, value_name = "N")]
    at_once: Option<String>,
    /// Disks wait for each other while the server would take more than this
    /// many watts, or "none". It never keeps a disk from being used: with no
    /// other coming up, the next one always goes ahead.
    #[arg(long, value_name = "WATTS")]
    limit: Option<String>,
    /// Be told once the server takes this many watts, or "none".
    #[arg(long, value_name = "WATTS")]
    warn: Option<String>,
    /// What the server takes without its disks, in watts (40).
    #[arg(long, value_name = "WATTS")]
    server: Option<u32>,
    /// What a disk takes that spins, in watts (8).
    #[arg(long, value_name = "WATTS")]
    spinning: Option<u32>,
    /// What a disk takes while it spins up, in watts (25): the amperes at 12 V
    /// on its data sheet, times 12.
    #[arg(long, value_name = "WATTS")]
    starting: Option<u32>,
    /// The UPS feeds this server alone: what it measures counts too.
    #[arg(long, value_name = "BOOL", action = clap::ArgAction::Set)]
    ups: Option<bool>,
}

fn spin_up(change: SpinUpChange) -> CmdResult {
    let info = match ask_server(&Request::SpinUp)? {
        Some(Response::SpinUp(info)) => *info,
        Some(Response::Error(e)) => return Err(e.into()),
        Some(_) => return Err("unexpected answer from paritas serve".into()),
        None => return Err("paritas serve is not running".into()),
    };
    let number = |text: &str, none: &str| -> Result<Option<u32>, String> {
        if text == none {
            return Ok(None);
        }
        let bad = |_| format!("{text}: give a whole number, or {none:?}");
        text.parse().map(Some).map_err(bad)
    };
    let mut s = info.settings.clone();
    if let Some(n) = &change.at_once {
        s.at_once = number(n, "all")?.unwrap_or(0);
    }
    if let Some(w) = &change.limit {
        s.limit = number(w, "none")?;
    }
    if let Some(w) = &change.warn {
        s.warn = number(w, "none")?;
    }
    s.base = change.server.unwrap_or(s.base);
    s.spinning = change.spinning.unwrap_or(s.spinning);
    s.starting = change.starting.unwrap_or(s.starting);
    s.ups = change.ups.unwrap_or(s.ups);
    s.check()?;
    if s != info.settings {
        let answer = ask_server(&Request::SetSpinUp { settings: s })?;
        return done(answer.ok_or("paritas serve is not running")?);
    }
    let watts = |w: Option<u32>| w.map_or("none".to_string(), |w| format!("{w} W"));
    match s.at_once {
        0 => println!("at a time   all that are used"),
        n => println!("at a time   {n}"),
    }
    println!("limit       {}", watts(s.limit));
    println!("told from   {}", watts(s.warn));
    println!(
        "reckoned    {} W for the server, {} W for a disk that spins, {} W for one that comes up",
        s.base, s.spinning, s.starting
    );
    if let Some(w) = info.measured {
        println!("measured    {w} W, by the UPS");
    }
    println!(
        "now         {} W: {} spinning, {} coming up, {} waiting",
        info.watts, info.spinning, info.starting, info.waiting
    );
    Ok(())
}

/// What `paritas spin-down` does.
#[derive(Subcommand)]
enum SpinDownCommand {
    /// Set how long a disk stays idle before it spins down: for all disks,
    /// or for those named (which then keep their own delay).
    Set {
        /// Minutes (up to 1440), `never`, or for named disks `default` (as
        /// all disks).
        delay: String,
        /// Disks, such as `disk 2` or `parity1`.
        disks: Vec<String>,
    },
    /// Spin disks of the running array down now.
    Now {
        /// Disks, such as `disk 2` or `parity1`.
        #[arg(required = true)]
        disks: Vec<String>,
    },
}

fn spin_down(action: Option<SpinDownCommand>) -> CmdResult {
    let request = match action {
        None => return show_spin_down(),
        Some(SpinDownCommand::Set { delay, disks }) => {
            let minutes = match delay.as_str() {
                "never" => Some(0),
                "default" if !disks.is_empty() => None,
                "default" => return Err("`default` is for named disks".into()),
                m => Some(m.parse::<u32>().map_err(|_| {
                    format!("{m}: give minutes, `never`, or `default` for named disks")
                })?),
            };
            Request::SetSpinDown {
                disks: join_member_words(&disks),
                minutes,
            }
        }
        Some(SpinDownCommand::Now { disks }) => Request::SpinDownNow {
            disks: join_member_words(&disks),
        },
    };
    done(ask_server(&request)?.ok_or("paritas serve is not running")?)
}

/// Shows how the array starts with the server, after changing what is given.
fn startup(
    automatic: Option<String>,
    wait: Option<u32>,
    if_disks_missing: Option<String>,
) -> CmdResult {
    let prefs = |request: &Request| match ask_server(request)? {
        Some(Response::WebPrefs(p)) => Ok(p),
        Some(Response::Error(e)) => Err(e.into()),
        Some(_) => Err("unexpected answer from paritas serve".into()),
        None => Err::<_, Box<dyn std::error::Error>>("paritas serve is not running".into()),
    };
    let mut p = prefs(&Request::WebPrefs)?;
    let was = p.startup.clone();
    if let Some(a) = automatic {
        p.startup.automatic = Some(a == "yes");
    }
    if let Some(w) = wait {
        p.startup.wait_seconds = Some(w);
    }
    if let Some(m) = if_disks_missing {
        p.startup.hold_if_missing = Some(m == "hold");
    }
    if p.startup != was {
        p = prefs(&Request::SetWebPrefs { prefs: p })?;
    }
    let s = &p.startup;
    let as_told = || "as paritas serve was told".to_string();
    println!(
        "starts by itself   {}",
        s.automatic
            .map_or_else(as_told, |a| if a { "yes" } else { "no" }.into())
    );
    println!(
        "waits for disks    {}",
        s.wait_seconds.map_or_else(as_told, |w| format!("{w} s"))
    );
    println!(
        "a disk is missing  {}",
        s.hold_if_missing.map_or_else(as_told, |h| if h {
            "hold: stay stopped until started by hand"
        } else {
            "start without it"
        }
        .into())
    );
    Ok(())
}

/// Member names given as words: `disk 2` may come as two words.
fn join_member_words(words: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in words {
        let numeric = w.chars().all(|c| c.is_ascii_digit());
        match out.last_mut() {
            Some(last) if numeric && last.chars().all(|c| c.is_alphabetic()) => {
                last.push(' ');
                last.push_str(w);
            }
            _ => out.push(w.clone()),
        }
    }
    out
}

fn show_spin_down() -> CmdResult {
    let ServerState::Running(s) = server_state()? else {
        return Err("needs the array served by paritas serve".into());
    };
    println!("{:<10} {:<22} STATE", "DISK", "SPINS DOWN");
    for m in &s.members {
        let Some(spin) = &m.spin else { continue };
        let delay = match spin.minutes {
            0 => "never".to_string(),
            n => format!("after {n} min idle"),
        };
        let delay = if spin.own {
            delay
        } else {
            format!("{delay} (all)")
        };
        let state = if let Some(why) = &spin.refused {
            format!("cannot be spun down: {why}")
        } else if let Some(at) = spin.down_since {
            format!("spun down {}", ago(at))
        } else {
            format!(
                "spinning, idle {}",
                paritasd::notify::duration(spin.idle_seconds)
            )
        };
        println!("{:<10} {:<22} {state}", m.name, delay);
    }
    Ok(())
}

fn rescan() -> CmdResult {
    if let Some(response) = ask_server(&Request::Rescan)? {
        return done(response);
    }
    let n = paritasd::hotplug::rescan()?;
    println!("asked {n} disk controller(s) to look for new disks");
    Ok(())
}

fn web(
    listen: std::net::SocketAddr,
    tls: &str,
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    password_file: PathBuf,
    redirect: Option<std::net::SocketAddr>,
    demo: bool,
) -> CmdResult {
    use paritas_web::auth::{Auth, PasswordSource, hash_password};
    use paritas_web::{App, Backend, SocketBackend, Web, demo::Demo};
    let stop = interrupt_flag()?;
    let local = listen.ip().is_loopback();
    let https = match tls {
        "on" => true,
        "off" => false,
        _ => !local,
    };
    let mut trusted = false;
    let mut certs = None;
    let config = if demo && cert.is_none() {
        println!("(the demo's self-signed certificate is kept in memory only)");
        let own = paritas_web::certs::Certs::demo()?;
        certs = Some(own.clone());
        if https { Some(own.config()?) } else { None }
    } else if https {
        // Never over a key someone named.
        let create = cert.is_none() && key.is_none();
        let (cert, key) = paritas_web::tls::paths(cert, key);
        let loaded = paritas_web::tls::load(&cert, &key, create)?;
        if loaded.created {
            println!("made a self-signed certificate: {}", cert.display());
        }
        println!("certificate fingerprint (SHA-256): {}", loaded.fingerprint);
        if loaded.trusted {
            // Browsers may then refuse plain HTTP, and a certificate
            // they do not trust, for this host for a year.
            println!("  signed by a certificate authority: browsers are told to use HTTPS only");
            trusted = true;
        } else if !Path::new(paritasd::certificate::OWN).exists() {
            println!(
                "  browsers warn about a self-signed certificate: check that the fingerprint \
                 they show matches this one before going on"
            );
        }
        if create {
            // The administrator's own may take its place while it runs.
            let read =
                |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()));
            let file = PathBuf::from(paritasd::certificate::OWN);
            let own = paritas_web::certs::Certs::new(&read(&cert)?, &read(&key)?, Some(file))?;
            certs = Some(own.clone());
            Some(own.config()?)
        } else {
            Some(loaded.config)
        }
    } else {
        None
    };
    let mut server =
        Web::bind(listen, config).map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    if let Some(from) = redirect {
        if !https {
            return Err("--redirect sends plain HTTP to HTTPS: it needs HTTPS".into());
        }
        let bound = server
            .redirect_from(from)
            .map_err(|e| format!("cannot listen on {from}: {e}"))?;
        println!("plain HTTP on port {} is sent to HTTPS", bound.port());
    }
    if let Some(certs) = &certs {
        server.watch(certs.clone());
    }
    let addr = server.addr();
    let scheme = if https { "https" } else { "http" };
    let shown = if addr.ip().is_unspecified() {
        format!(
            "{scheme}://<this machine>:{}/ (every interface)",
            addr.port()
        )
    } else if local {
        format!("{scheme}://localhost:{}/", addr.port())
    } else {
        format!("{scheme}://{addr}/")
    };
    println!(
        "serving the web interface{} on {shown}; Ctrl-C to stop",
        if demo { " (demo array)" } else { "" }
    );
    if !local && !https {
        println!(
            "warning: without HTTPS, logging in is only possible on localhost: from the \
             network the page shows nothing but that"
        );
    }
    let (backend, source): (Box<dyn Backend>, PasswordSource) = if demo {
        println!("the demo password is \"{}\"", paritas_web::demo::PASSWORD);
        let hash = hash_password(paritas_web::demo::PASSWORD)?;
        (Box::new(Demo::new()), PasswordSource::Fixed(hash))
    } else {
        let socket = SOCKET.get().expect("set in main").clone();
        (
            Box::new(SocketBackend::new(socket)),
            PasswordSource::File(password_file),
        )
    };
    let auth = Auth::new(source);
    if let Some(code) = auth.setup_code()?.filter(|_| local || https) {
        println!(
            "no password is set yet: choose it on the page, with the setup code {code} (or set \
             one with `paritas web-password`); until then the page shows nothing else"
        );
    }
    // The server's threads need the backend for as long as the process runs.
    let backend: &'static dyn Backend = Box::leak(backend);
    let app = App::new(backend, auth, local, https, demo)
        .with_hsts(trusted)
        .with_certs(certs);
    let app = std::sync::Arc::new(app);
    server.run(app, &stop)?;
    Ok(())
}

#[derive(Subcommand)]
enum CertificateCommand {
    /// Show whom it is for, who signed it, and until when it is good.
    Show,
    /// Serve the web page with your own certificate, from now on.
    Set {
        /// The certificate, in PEM, with those that lead to its authority
        /// (often called fullchain.pem).
        cert: PathBuf,
        /// Its key, in PEM, if it is in a file of its own.
        key: Option<PathBuf>,
    },
    /// Go back to the certificate Paritas made.
    Remove,
}

/// `paritas certificate`: works on the file, which the running web server
/// looks at every few seconds.
fn certificate(action: CertificateCommand) -> CmdResult {
    use paritas_web::{certs, tls};
    let own = Path::new(paritasd::certificate::OWN);
    match action {
        CertificateCommand::Show => {
            let mine = own.exists();
            let file = if mine {
                own
            } else {
                Path::new(tls::DEFAULT_CERT)
            };
            let c = paritasd::certificate::read_file(file)?;
            println!(
                "certificate  {}",
                if mine { "your own" } else { "made by Paritas" }
            );
            println!("for          {}", c.names.join(", "));
            println!(
                "signed by    {}",
                if c.self_signed { "itself" } else { &c.issuer }
            );
            println!("fingerprint  {} (SHA-256)", c.fingerprint);
            let left = c.until - paritasd::record::now() as i64;
            println!(
                "good until   {}",
                match left {
                    ..=0 => "it has ended".to_string(),
                    l => format!("{} from now", paritasd::notify::duration(l as u64)),
                }
            );
        }
        CertificateCommand::Set { cert, key } => {
            let mut pem = String::new();
            for file in [Some(cert), key].into_iter().flatten() {
                let text = std::fs::read_to_string(&file)
                    .map_err(|e| format!("{}: {e}", file.display()))?;
                pem.push_str(&text);
                pem.push('\n');
            }
            println!("{}", certs::put(own, &pem)?);
        }
        CertificateCommand::Remove => {
            certs::take_away(own)?;
            println!("the page has the certificate Paritas made: browsers warn about it");
        }
    }
    Ok(())
}

fn web_two_step_off(path: &Path) -> CmdResult {
    if paritas_web::auth::two_step_off(path)? {
        println!("two-step login is off: the password is enough to log in to the web page");
    } else {
        println!("two-step login was not on");
    }
    Ok(())
}

/// Asks for the password that `whom` has elsewhere: once, as it is known.
fn ask_password(whom: &str, stdin: bool) -> Result<String, Box<dyn std::error::Error>> {
    if !stdin {
        return Ok(rpassword::prompt_password(format!("Password of {whom}: "))?);
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

fn web_password(path: &Path, stdin: bool) -> CmdResult {
    use paritas_web::auth::{check_new_password, hash_password, write_password_file};
    let password = if stdin {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        line.trim_end_matches(['\r', '\n']).to_owned()
    } else {
        let first = rpassword::prompt_password("New web interface password: ")?;
        check_new_password(&first)?;
        let again = rpassword::prompt_password("Again: ")?;
        if first != again {
            return Err("the passwords differ".into());
        }
        first
    };
    check_new_password(&password)?;
    write_password_file(path, &hash_password(&password)?)?;
    println!("password set in {}", path.display());
    println!("whoever was logged in to the web page is logged out");
    Ok(())
}
/// The server's health summary: its headline, then what it means, wrapped.
fn print_summary(s: &paritasd::control::HealthSummary) {
    println!("health     {}", s.title);
    let mut line = String::new();
    for word in s.detail.split_whitespace() {
        if !line.is_empty() && line.len() + word.len() > 66 {
            println!("           {line}");
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        println!("           {line}");
    }
}

fn print_health(spare_redundancy: Option<usize>, rebuilding: &[String], parity: bool) {
    match spare_redundancy {
        None if !parity => println!(
            "health     data unavailable: a disk is missing, and there is no parity disk (put it \
             back to read what it holds)"
        ),
        Some(0) if !parity => println!("health     unprotected: there is no parity disk"),
        None => println!(
            "health     data unavailable: more disks are missing than parity can cover \
             (put them back to read what they hold)"
        ),
        Some(0) => println!("health     unprotected: another failure loses data"),
        Some(n) => println!("health     can survive {n} more disk failure(s)"),
    }
    if !rebuilding.is_empty() {
        let verb = if rebuilding.len() == 1 {
            "finishes"
        } else {
            "finish"
        };
        println!(
            "           until {} {verb} rebuilding",
            rebuilding.join(" and ")
        );
    }
}

/// A member's state, as the server names it, in words.
fn state_words(state: &str) -> &str {
    match state {
        "foldingin" => "folding in",
        "foldingout" => "folding out",
        "missingfoldingin" => "missing (folding in)",
        paritasd::control::COMING_BACK => "back, being brought up to date",
        "missingfoldingout" => "missing (folding out)",
        other => other,
    }
}

fn progress(checkpoint: Option<u64>, bytes: u64) -> String {
    checkpoint.map_or_else(String::new, |c| {
        format!("{:.1}%", 100.0 * c as f64 / bytes as f64)
    })
}

/// Shows the live status from `paritas serve`.
/// The parity check lines of the live status.
fn print_check(c: &paritasd::control::CheckInfo) {
    if let Some(r) = &c.running {
        let pct = if r.total == 0 {
            100.0
        } else {
            100.0 * r.position as f64 / r.total as f64
        };
        let rate = (r.position * 1000)
            .checked_div(r.millis)
            .map_or_else(String::new, |b| format!(", {}/s", human(b)));
        println!(
            "check      {pct:.1}% of {}{rate}, {} mismatched byte(s){}",
            human(r.total),
            r.found.mismatched,
            if r.paused {
                " (paused: `paritas check --resume`)".to_string()
            } else if c.waiting {
                format!(
                    " (waiting: {}{})",
                    c.waiting_for.as_deref().unwrap_or("a rebuild is running"),
                    c.seconds_left.map_or_else(String::new, |left| format!(
                        "; done in about {}",
                        paritasd::notify::duration(left)
                    ))
                )
            } else if let Some(left) = c.seconds_left {
                format!(
                    ", about {} left{}",
                    paritasd::notify::duration(left),
                    if c.slowed {
                        " (slowed: the shares are busy)"
                    } else {
                        ""
                    }
                )
            } else if c.slowed {
                " (slowed: the shares are busy)".to_string()
            } else {
                ", estimating the time left".to_string()
            }
        );
    } else if let Some(last) = c.history.first() {
        println!(
            "check      last {} {}: {} mismatched byte(s){}",
            match last.outcome {
                paritasd::check::Outcome::Finished => "finished",
                paritasd::check::Outcome::Cancelled => "cancelled",
                paritasd::check::Outcome::Failed => "failed",
            },
            ago(last.ended),
            last.found.mismatched,
            next_check(c)
        );
        if last.found.mismatched > 0 {
            match &last.files {
                None => println!("           looking up the files there"),
                Some(files) => {
                    for f in &files.files {
                        let sure = if f.sure { "damaged" } else { "may be damaged" };
                        println!("           {sure}: {}", f.path);
                    }
                    if files.files.is_empty() || files.more || !files.unknown.is_empty() {
                        println!("           {}", files.told());
                    }
                }
            }
        }
    } else {
        println!("check      never run{}", next_check(c));
    }
}

/// "; next in 12 days", or nothing.
fn next_check(c: &paritasd::control::CheckInfo) -> String {
    match c.next_due {
        Some(t) if c.every_days > 0 => {
            let now = paritasd::check::now();
            let days = t.saturating_sub(now).div_ceil(86_400);
            let hours = c
                .hours
                .as_ref()
                .map_or_else(String::new, |h| format!(", from {h} only"));
            if days == 0 {
                format!("; next one soon{hours}")
            } else {
                format!("; next in {days} day(s){hours}")
            }
        }
        _ => "; none scheduled".into(),
    }
}

/// "3 hours ago", "2 days ago".
fn ago(t: u64) -> String {
    let s = paritasd::check::now().saturating_sub(t);
    match s {
        s if s >= 2 * 86_400 => format!("{} days ago", s / 86_400),
        s if s >= 2 * 3600 => format!("{} hours ago", s / 3600),
        s if s >= 120 => format!("{} minutes ago", s / 60),
        _ => "just now".into(),
    }
}

/// How far a disk is that is to use more of its disk.
fn growing_words(g: &paritasd::control::GrowStatus) -> String {
    if g.ready {
        return format!(
            "{} is ready to be larger: {}, once the array was stopped and started",
            g.member,
            human(g.bytes)
        );
    }
    let left = g
        .seconds_left
        .map(|t| format!(", about {} left", paritasd::notify::duration(t)));
    format!(
        "{} to {}: {}, {} of {} made ready{}",
        g.member,
        human(g.bytes),
        progress(Some(g.done), g.total.max(1)),
        human(g.done),
        human(g.total),
        left.unwrap_or_default()
    )
}

fn print_live(s: &ArrayStatus) {
    if let Some(name) = &s.name {
        println!("name       {name}");
    }
    println!("array      {}", s.array_uuid);
    println!("generation {}", s.generation);
    println!("running    served by process {}", s.pid);
    println!("region     {}", human(s.region_size));
    println!("dirty      {} region(s)", s.dirty_regions);
    if s.parity_in_doubt > 0 {
        println!(
            "doubt      parity in {} may be wrong (a crash while a disk was missing); \
             recomputed when every data disk is back",
            human(s.parity_in_doubt)
        );
    }
    if s.members.iter().any(|m| m.name.starts_with("parity")) {
        print_check(&s.parity_check);
    } else {
        println!("check      there is no parity disk, so there is nothing to check");
    }
    if let Some(c) = &s.changing {
        let left = c
            .seconds_left
            .map(|t| format!(", about {} left", paritasd::notify::duration(t)));
        println!(
            "changing   {} to {}: {}, {} of {}{}",
            c.member,
            c.disk.display(),
            progress(Some(c.done), c.total.max(1)),
            human(c.done),
            human(c.total),
            left.unwrap_or_default()
        );
    }
    for g in &s.growing {
        println!("growing    {}", growing_words(g));
    }
    println!();
    for m in &s.members {
        let disk = m
            .disk
            .as_ref()
            .map_or_else(|| "not present".into(), |p| p.display().to_string());
        let mut notes = Vec::new();
        if let Some(h) = &m.health {
            notes.push(degrees(&format!("health {}", h.summary())));
        }
        if let Some(why) = &m.set_aside {
            notes.push(format!("set aside: {why}"));
        }
        if let Some(why) = &m.failed {
            notes.push(format!("failed: {why}"));
        }
        if m.spin.as_ref().is_some_and(|s| s.down_since.is_some()) {
            notes.push("spun down".into());
        }
        if m.read_errors > 0 {
            notes.push(format!("{} read error(s) corrected", m.read_errors));
        }
        if m.write_errors > 0 {
            notes.push(format!("{} failed write(s) retried", m.write_errors));
        }
        if !m.lost.is_empty() {
            let bytes: u64 = m.lost.iter().map(|[a, b]| b - a).sum();
            notes.push(format!("{} lost (paritas lost)", human(bytes)));
        }
        if !m.suspect.is_empty() {
            let bytes: u64 = m.suspect.iter().map(|[a, b]| b - a).sum();
            notes.push(format!(
                "{} rebuilt from parity in doubt, may be wrong (paritas lost)",
                human(bytes)
            ));
        }
        if m.slow_io.count > 0 {
            notes.push(format!(
                "{} slow request(s), the slowest {:.0} s",
                m.slow_io.count,
                m.slow_io.worst_ms as f64 / 1000.0
            ));
        }
        if let (Some(rate), Some(left)) = (m.per_second, m.seconds_left) {
            notes.insert(
                0,
                format!(
                    "{}/s, about {} left",
                    human(rate),
                    paritasd::notify::duration(left)
                ),
            );
        }
        println!(
            "  {:<9} {:<18} {:>10}  {:<12} {:<6}  {}",
            m.name,
            disk,
            human(m.bytes),
            state_words(&m.state),
            progress(m.checkpoint, m.bytes),
            notes.join("; ")
        );
    }
    println!();
    print_summary(&s.summary);
    println!();
    for d in &s.devices {
        let fs = match (&d.filesystem, &d.mount_point, &d.space) {
            (_, Some(point), Some(space)) => format!(
                "{} on {}, {} free of {}",
                d.filesystem.as_deref().unwrap_or("mounted"),
                point.display(),
                human(space.free),
                human(space.bytes)
            ),
            (_, Some(point), None) => format!("mounted on {}", point.display()),
            _ if d.locked => "encrypted, locked (paritas unlock)".into(),
            (Some(fs), None, _) => format!("{fs}, not mounted"),
            (None, None, _) if d.pending => "being looked at (just started)".into(),
            (None, None, _) if d.unknown_data => "data that is not known, not mounted".into(),
            (None, None, _) => "no filesystem (paritas format)".into(),
        };
        let error = d
            .mount_error
            .as_ref()
            .map_or_else(String::new, |e| format!(": {e}"));
        println!(
            "  {:<9} {:<18} {:>10}  {fs}{}{error}{}",
            d.name,
            d.path.display(),
            human(d.bytes),
            if d.encrypted && !d.locked {
                ", encrypted"
            } else {
                ""
            },
            match (d.emulated, s.spare_redundancy.is_some()) {
                (false, _) => "",
                (true, true) => "  (emulated from parity)",
                (true, false) if !s.members.iter().any(|m| m.name.starts_with("parity")) => {
                    "  (cannot be read: its disk is missing)"
                }
                (true, false) => "  (cannot be read: more disks missing than parity covers)",
            }
        );
    }
    if let Some(c) = &s.cache {
        println!();
        for line in cache::describe(c) {
            println!("{line}");
        }
    }
    for other in &s.beside {
        println!();
        print_live(other);
    }
}

fn status(array: Option<String>, devices: Vec<PathBuf>) -> CmdResult {
    let array = parse_array(array)?;
    match server_state()? {
        ServerState::Running(live) if array.is_none_or(|a| a.to_string() == live.array_uuid) => {
            print_live(&live);
            return Ok(());
        }
        ServerState::Stopped(s) if s.starting => {
            println!(
                "server     paritas serve (process {}) is starting the array",
                s.pid
            );
        }
        ServerState::Stopped(s) => {
            println!(
                "server     paritas serve (process {}) runs with the array stopped: \
                 `paritas start` starts it",
                s.pid
            );
            if let Some(e) = &s.last_error {
                println!("last error {e}");
            }
            if let Some(why) = &s.held {
                println!("held       {why}");
            }
            if let Some(p) = &s.problem {
                println!("problem    {p}");
            }
        }
        _ => {}
    }
    let (inspection, unusable) = inspect(probe_all(&devices_or_scan(devices)?), array);
    for (path, e) in &unusable {
        println!("warning: {} is unusable: {e}", path.display());
    }
    let inspection = inspection?;
    let a = &inspection.assembly;
    let sb = &a.superblock;
    println!("array      {}", sb.array_uuid);
    println!("generation {}", sb.generation);
    println!(
        "stopped    {}",
        if sb.clean {
            "cleanly"
        } else if !sb.has_parity() {
            "uncleanly"
        } else {
            "uncleanly (parity resync needed)"
        }
    );
    println!("region     {}", human(sb.region_size));
    println!();
    let returning = paritasd::runtime::returning_members(a);
    let mut members = sb.members.clone();
    members.sort_by_key(|m| m.member);
    for m in &members {
        let device = a
            .present
            .get(&m.member)
            .map(|p| p.display().to_string())
            .or_else(|| {
                a.stale.get(&m.member).map(|p| {
                    if returning.contains(&m.member) {
                        format!("{} (back)", p.display())
                    } else {
                        format!("{} (stale)", p.display())
                    }
                })
            })
            .unwrap_or_else(|| "not found".into());
        println!(
            "  {:<9} {:<18} {:>10}  {:<12} {}",
            member_name(m.member),
            device,
            human(m.data_region_bytes),
            state_name(m.state),
            progress(
                m.state.has_checkpoint().then_some(m.checkpoint),
                m.data_region_bytes
            )
        );
    }
    println!();
    let h = paritasd::runtime::health_with_returning(a, &returning);
    let rebuilding: Vec<String> = h.rebuilding.iter().map(|&m| member_name(m)).collect();
    print_health(h.spare_redundancy, &rebuilding, sb.has_parity());
    if !returning.is_empty() {
        let names: Vec<String> = returning.iter().map(|&m| member_name(m)).collect();
        println!(
            "back       {}: starting brings {} up to date, rebuilding only what \
             changed while {} gone",
            paritasd::names::list(&names),
            if names.len() == 1 { "it" } else { "them" },
            if names.len() == 1 {
                "it was"
            } else {
                "they were"
            }
        );
    }
    for (path, what) in &inspection.needs_repair {
        println!(
            "repair     {}: {what} will be rewritten at start",
            path.display()
        );
    }
    for path in &a.foreign {
        println!(
            "foreign    {} belongs to another array or was removed",
            path.display()
        );
    }
    Ok(())
}

fn parse_uuid(s: &str) -> Option<paritas_core::format::Uuid> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        return None;
    }
    let mut b = [0u8; 16];
    for (i, byte) in b.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(paritas_core::format::Uuid(b))
}

/// The release to install where none was named: the newest, but a test release
/// only where one is running. Why there is none, if so.
fn newest_of(list: &[paritasd::update::Release], running: &str) -> Result<String, String> {
    let mut newer = list.iter().filter(|r| r.newer && r.zip_url.is_some());
    let test = newer.clone().next();
    match (newer.find(|r| !r.prerelease), test) {
        (Some(r), _) => Ok(r.version.clone()),
        (None, Some(r)) if paritasd::update::is_beta(running) => Ok(r.version.clone()),
        (None, Some(r)) => Err(format!(
            "{0} is newer than {running}, but a test release, which is installed only by its name: \
             `paritas system update install {0}`",
            r.version
        )),
        (None, None) => Err(format!("{running} is the newest release")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_newer_test_release_is_told_of() {
        let release = |version: &str, newer, prerelease| paritasd::update::Release {
            version: version.into(),
            newer,
            prerelease,
            zip_url: Some("https://example.com/x.zip".into()),
            ..Default::default()
        };
        // Where one is running, the next one is what is wanted.
        let next = [release("0.9.10", true, true)];
        assert_eq!(newest_of(&next, "0.9.9"), Ok("0.9.10".into()));
        let old = release("1.0.0", false, true);
        let test = release("1.1.0-rc.1", true, true);
        let list = [test.clone(), old.clone()];
        let why = newest_of(&list, "1.0.0").unwrap_err();
        assert!(why.contains("install 1.1.0-rc.1`"), "{why}");
        let list = [
            release("1.1.0-rc.1", true, true),
            release("1.1.0", true, false),
            test,
        ];
        assert_eq!(newest_of(&list, "1.0.0"), Ok("1.1.0".into()));
        let why = newest_of(&[old], "1.0.0").unwrap_err();
        assert_eq!(why, "1.0.0 is the newest release");
    }

    use super::*;

    use paritas_core::format::DEFAULT_REGION_SIZE;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("64M"), Ok(64 << 20));
        assert_eq!(parse_size("1G"), Ok(1 << 30));
        assert_eq!(parse_size("4096"), Ok(4096));
        assert!(parse_size("x").is_err());
        assert!(parse_size("99999999999G").is_err());
        assert_eq!(human(1536), "1.5 KiB");
        assert_eq!(human(DEFAULT_REGION_SIZE), "64.0 MiB");
    }

    #[test]
    fn uuids() {
        let u = paritas_core::format::METADATA_PARTITION_TYPE;
        assert_eq!(parse_uuid(&u.to_string()), Some(u));
        assert_eq!(parse_uuid("zz"), None);
    }
}
