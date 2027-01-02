//! Where the web interface gets the array's state and sends its requests:
//! the control socket of `paritas serve`, or the demo.

use paritasd::control::{ArrayStatus, DiskDetail, DiskInfo, StoppedStatus};
use paritasd::health::SelfTest;
use paritasd::notify::{NotificationList, NotifyInfo, Settings};
use paritasd::prefs::WebPrefs;
use paritasd::shares::{ShareConfig, ShareStatus};
use paritasd::system::{SystemInfo, SystemSettings};
use std::path::{Path, PathBuf};

/// Where the web server keeps an uploaded release until it is installed:
/// its CacheDirectory= (paritas-web.service), in memory on Paritas OS.
pub const UPLOAD_DIR: &str = paritasd::update::UPLOADS;

/// Why files cannot be browsed with this backend.
const DOCKER_HERE: &str = "Docker is run by paritas serve on the Paritas OS";
const CACHE_HERE: &str = "the cache is run by paritas serve, on Linux";
const HARDWARE_HERE: &str = "the hardware is read on the server, on Linux";
const FILES_HERE: &str = "files are browsed on Linux, with paritas serve running";

/// The array's state: `None` if it is not being served.
pub type StatusResult = Result<Option<ArrayStatus>, String>;

/// What came of an act on encryption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncryptionDone {
    /// What was done.
    Said(String),
    /// A passphrase was chosen: its recovery key, to be shown once.
    RecoveryKey(String),
}

/// What the web interface can ask of the array.
pub trait Backend: Send + Sync {
    /// The array's state.
    fn status(&self) -> StatusResult;
    /// The disks not in use by the array.
    fn disks(&self) -> Result<Vec<DiskInfo>, String>;
    /// Replaces a missing member with a disk, which must be blank or that
    /// member's own disk (never forced from the web).
    fn replace(&self, member: &str, disk: &Path, erase: bool) -> Result<String, String>;
    /// Stops the array.
    fn stop(&self) -> Result<String, String>;
    /// Accepts out-of-date data disks as they are and starts the stopped
    /// array, rebuilding parity.
    fn trust(&self, _members: Vec<String>) -> Result<String, String> {
        Err("accepting disks is not possible here".into())
    }
    /// Starts, pauses, resumes or cancels a parity check, or sets how
    /// often one runs, and at what hours (see [`paritasd::control::Request::ParityCheck`]).
    fn parity_check(
        &self,
        _action: &str,
        _policy: Option<String>,
        _every_days: Option<u32>,
        _hours: Option<String>,
        _array: Option<String>,
    ) -> Result<String, String> {
        Err("parity checks are not possible here".into())
    }
    /// Adds a disk to the stopped array as a new data disk, or a new
    /// parity disk if `parity`, and starts the array, erasing the disk if
    /// it is not blank and `erase`.
    /// To the array called `array`, if there are several.
    fn add_disk(
        &self,
        _disk: &Path,
        _erase: bool,
        _parity: bool,
        _array: Option<String>,
    ) -> Result<String, String> {
        Err("adding a disk is not possible here".into())
    }
    /// Creates an array on unassigned disks and starts it, erasing disks
    /// that are not blank if `erase`; without a parity disk only if
    /// `unprotected`.
    fn create(
        &self,
        _parity: Vec<PathBuf>,
        _data: Vec<PathBuf>,
        _erase: bool,
        _unprotected: bool,
    ) -> Result<String, String> {
        Err("creating an array is not possible here".into())
    }
    /// The array as found on the disks, if the server runs with it
    /// stopped; `None` otherwise.
    fn stopped(&self) -> Result<Option<StoppedStatus>, String> {
        Ok(None)
    }
    /// Starts the stopped array; `force` starts it even with members not
    /// found.
    fn start(&self, _force: bool) -> Result<String, String> {
        Err("starting is not possible here".into())
    }
    /// Spins a disk not in the array down and detaches it, for hot-swapping.
    fn detach(&self, disk: &Path) -> Result<String, String>;
    /// Looks for disks put in since.
    fn rescan(&self) -> Result<String, String>;
    /// Makes a filesystem on a data disk's device, which must have none,
    /// and mounts it. Data on it that is not known is erased only with
    /// `erase`. Whether it is encrypted is as with the other disks of its array
    /// if `encrypt` does not say.
    fn format(
        &self,
        member: &str,
        filesystem: &str,
        erase: bool,
        encrypt: Option<bool>,
    ) -> Result<String, String>;
    /// The user shares; `None` if the array is not being served.
    fn shares(&self) -> Result<Option<Vec<ShareStatus>>, String>;
    /// Creates a share or changes its settings.
    fn save_share(&self, config: ShareConfig) -> Result<String, String>;
    /// Removes an empty share.
    fn remove_share(&self, name: &str, delete_files: bool) -> Result<String, String>;
    /// The users who may use the shares.
    fn users(&self) -> Result<Vec<String>, String>;
    /// Adds a user.
    fn add_user(&self, name: &str, password: &str) -> Result<String, String>;
    /// Changes a user's password.
    fn set_password(&self, name: &str, password: &str) -> Result<String, String>;
    /// Removes a user.
    fn remove_user(&self, name: &str) -> Result<String, String>;
    /// The share holding each user's own folder, if users have one.
    fn user_shares(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// The places files can be browsed.
    fn file_roots(&self) -> Result<Vec<paritasd::files::FileRoot>, String> {
        Err(FILES_HERE.into())
    }
    // `who`, below: the Paritas user it is done for, with their rights to
    // files and no more; `None` for whoever may do everything.
    /// The entries of folder `path` in `place`.
    fn list_files(
        &self,
        _who: Option<&str>,
        _place: &str,
        _path: &str,
    ) -> Result<Vec<paritasd::files::FileEntry>, String> {
        Err(FILES_HERE.into())
    }
    /// Makes folder `name` in folder `path`.
    fn make_folder(
        &self,
        _who: Option<&str>,
        _place: &str,
        _path: &str,
        _name: &str,
    ) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Renames `path` to `name`.
    fn rename_file(
        &self,
        _who: Option<&str>,
        _place: &str,
        _path: &str,
        _name: &str,
    ) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Starts a copy, move or deletion.
    fn file_op(&self, _who: Option<&str>, _op: paritasd::files::FileOp) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// The copies, moves and deletions.
    fn file_jobs(&self) -> Result<Vec<paritasd::files::FileJob>, String> {
        Ok(Vec::new())
    }
    /// Cancels one.
    fn cancel_file_job(&self, _id: u64) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Opens file `path` to read: the file, its name and size.
    fn open_file(
        &self,
        _who: Option<&str>,
        _place: &str,
        _path: &str,
    ) -> Result<(crate::Reader, String, u64), String> {
        Err(FILES_HERE.into())
    }
    /// Starts an upload of `name` into `path`: a file to fill, and its
    /// temporary path, for [`Backend::finish_upload`].
    fn start_upload(
        &self,
        _who: Option<&str>,
        _place: &str,
        _path: &str,
        _name: &str,
        _bytes: u64,
    ) -> Result<(std::fs::File, String), String> {
        Err(FILES_HERE.into())
    }
    /// Names an upload once filled: the name it got.
    fn finish_upload(
        &self,
        _who: Option<&str>,
        _place: &str,
        _temp: &str,
        _name: &str,
        _conflict: paritasd::files::Conflict,
    ) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Removes an upload that did not finish.
    fn abort_upload(
        &self,
        _who: Option<&str>,
        _place: &str,
        _temp: &str,
    ) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Opens an upload not finished to add to it: the file, at its end,
    /// and its size so far.
    fn resume_upload(
        &self,
        _who: Option<&str>,
        _place: &str,
        _temp: &str,
    ) -> Result<(std::fs::File, u64), String> {
        Err(FILES_HERE.into())
    }
    /// Undoes a job, within ten minutes of it.
    fn undo_file_job(&self, _who: Option<&str>, _id: u64) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// The array's disks holding `path` of share `place`.
    fn locate_file(
        &self,
        _place: &str,
        _path: &str,
    ) -> Result<Vec<paritasd::files::FileRoot>, String> {
        Err(FILES_HERE.into())
    }
    /// A zip of `items`, made as it is read, and its name.
    fn open_zip(
        &self,
        _who: Option<&str>,
        _place: &str,
        _items: &[String],
    ) -> Result<(crate::Reader, String), String> {
        Err(FILES_HERE.into())
    }
    /// Starts downloading `url` into folder `path`.
    fn fetch_url(
        &self,
        _place: &str,
        _path: &str,
        _url: &str,
        _conflict: paritasd::files::Conflict,
    ) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Starts writing image `path` onto unassigned disk `disk`.
    fn write_image(
        &self,
        _place: &str,
        _path: &str,
        _disk: &Path,
        _confirm: &str,
    ) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Mounts an unassigned disk's filesystems to browse them.
    fn mount_disk(&self, _disk: &Path) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Unmounts them.
    fn unmount_disk(&self, _disk: &Path) -> Result<String, String> {
        Err(FILES_HERE.into())
    }
    /// Gives each user a share of their own, in `share`, or none.
    fn set_user_shares(&self, _share: Option<String>) -> Result<String, String> {
        Err("not supported here".into())
    }
    /// The system's settings.
    fn system(&self) -> Result<SystemInfo, String> {
        Err("needs Linux".into())
    }
    /// Changes the system's settings.
    fn set_system(&self, _settings: SystemSettings) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Keeps the network change waiting to be confirmed.
    fn confirm_network(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Undoes the network change waiting to be confirmed.
    fn revert_network(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Docker and its Compose projects.
    fn docker(&self) -> Result<paritasd::docker::DockerInfo, String> {
        Err(DOCKER_HERE.into())
    }
    /// Makes the cache on an unassigned disk, erasing it if it is not blank
    /// and `erase`.
    fn set_cache(
        &self,
        _disk: &Path,
        _filesystem: Option<String>,
        _erase: bool,
        _mirror: Option<&Path>,
        _encrypt: Option<bool>,
    ) -> Result<String, String> {
        Err(CACHE_HERE.into())
    }
    /// Mirrors the cache on `disk`, in place of `instead` if both of its
    /// disks are there.
    fn mirror_cache(
        &self,
        _disk: &Path,
        _instead: Option<&Path>,
        _erase: bool,
    ) -> Result<String, String> {
        Err(CACHE_HERE.into())
    }
    /// Stops using the cache (`force`: even with shares' files on it).
    fn remove_cache(&self, _force: bool) -> Result<String, String> {
        Err(CACHE_HERE.into())
    }
    /// Changes the cache's minimum free space or the mover's time
    /// (`HH:MM` or `off`).
    fn set_cache_settings(
        &self,
        _min_free: Option<u64>,
        _mover_at: Option<String>,
    ) -> Result<String, String> {
        Err(CACHE_HERE.into())
    }
    /// Starts or stops the mover.
    fn mover(&self, _action: &str) -> Result<String, String> {
        Err(CACHE_HERE.into())
    }
    /// Plans, starts or ends the emptying of a data disk.
    fn empty_disk(
        &self,
        _action: &str,
        _disk: Option<String>,
        _to: Vec<String>,
        _order: Option<String>,
        _share: Option<String>,
    ) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Takes a data disk that was emptied out of the array.
    fn take_out(&self, _disk: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Turns Docker on or off, or moves its data to another disk.
    fn set_docker(
        &self,
        _enabled: Option<bool>,
        _location: Option<String>,
        _look_for_updates: Option<bool>,
    ) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Looks for newer images of the containers now.
    fn look_for_images(&self) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Adds a registry of images, or changes one.
    fn set_registry(
        &self,
        _registry: paritasd::docker_registries::NewRegistry,
    ) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Forgets a registry.
    fn remove_registry(&self, _address: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// A Compose project's variables, as they were written.
    fn project_env(&self, _name: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// A Compose project's file.
    fn compose_file(&self, _name: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Adds or changes a Compose project.
    fn save_project(
        &self,
        _name: &str,
        _compose: &str,
        _env: Option<&str>,
        _autostart: Option<bool>,
    ) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Takes a Compose project down and removes it.
    fn remove_project(&self, _name: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// `up`, `down`, `restart`, `pull` or `update` a project.
    fn project_action(&self, _name: &str, _action: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// A project's logs, the last `lines` of each container's.
    fn project_logs(&self, _name: &str, _lines: u32) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Sets how often each disk tests itself, in days; 0 for never.
    fn set_self_tests(&self, _every_days: u32) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Opens a terminal running root's shell.
    fn open_console(
        &self,
        _cols: u16,
        _rows: u16,
    ) -> Result<Box<dyn crate::consoles::Terminal>, String> {
        Err("needs Linux".into())
    }
    /// The optional packages.
    fn packages(&self) -> Result<paritasd::packages::PackagesInfo, String> {
        Err(paritasd::packages::NOT_MANAGED.into())
    }
    /// Installs an optional package, or removes it.
    fn set_package(&self, _name: &str, _installed: bool) -> Result<String, String> {
        Err(paritasd::packages::NOT_MANAGED.into())
    }
    /// The certificate gotten for the page, and how that goes.
    fn acme(&self) -> Result<paritasd::acme::AcmeInfo, String> {
        Err(paritasd::acme::NOT_MANAGED.into())
    }
    /// Gets one, and renews it from then on.
    fn set_acme(&self, _settings: paritasd::acme::AcmeSettings) -> Result<String, String> {
        Err(paritasd::acme::NOT_MANAGED.into())
    }
    /// Renews it no more.
    fn forget_acme(&self) -> Result<String, String> {
        Err(paritasd::acme::NOT_MANAGED.into())
    }
    /// Asks something about Mirror Backup: what the answer holds, or
    /// `{"done":"…"}`.
    fn mirror(&self, _ask: paritasd::control::Request) -> Result<serde_json::Value, String> {
        Err(paritasd::mirror_backup::receiving::NOT_MANAGED.into())
    }
    /// The arrays there are.
    fn arrays(&self) -> Result<Vec<paritasd::arrays::ArrayInfo>, String> {
        Err("the arrays are not known here".into())
    }
    /// Starts, stops, names, lets in or forgets one.
    fn act_on_array(
        &self,
        _action: &str,
        _array: &str,
        _name: Option<String>,
    ) -> Result<String, String> {
        Err("the arrays are not known here".into())
    }
    /// What is encrypted.
    fn encryption(&self) -> Result<paritasd::crypt::EncryptionInfo, String> {
        Err("encryption is not known here".into())
    }
    /// Chooses the passphrase, or opens the disks with it.
    fn act_on_encryption(&self, _act: paritasd::crypt::Act) -> Result<EncryptionDone, String> {
        Err("encryption is not known here".into())
    }
    /// The pools, and those on connected disks that are not known.
    fn pools(&self) -> Result<Vec<paritasd::pools::PoolStatus>, String> {
        Err("pools are not known here".into())
    }
    /// Makes a pool, or does something to one.
    fn act_on_pool(&self, _pool: &str, _act: paritasd::pools::PoolAct) -> Result<String, String> {
        Err("pools are not known here".into())
    }
    /// The shares of other computers mounted here.
    fn remotes(&self) -> Result<paritasd::remotes::RemotesInfo, String> {
        Err(paritasd::remotes::NOT_MANAGED.into())
    }
    /// Keeps one, new or the one called `was`, and mounts it.
    fn save_remote(
        &self,
        _share: paritasd::remotes::RemoteShare,
        _was: Option<String>,
    ) -> Result<String, String> {
        Err(paritasd::remotes::NOT_MANAGED.into())
    }
    /// Connects, disconnects or forgets one.
    fn act_on_remote(
        &self,
        _name: &str,
        _action: paritasd::remotes::RemoteAction,
    ) -> Result<String, String> {
        Err(paritasd::remotes::NOT_MANAGED.into())
    }
    /// Tailscale, as it is.
    fn tailscale(&self) -> Result<paritasd::tailscale::TailscaleInfo, String> {
        Err(paritasd::tailscale::NOT_MANAGED.into())
    }
    /// Wi-Fi as it is.
    fn wifi(&self) -> Result<paritasd::wifi::WifiInfo, String> {
        Err(paritasd::wifi::NOT_MANAGED.into())
    }
    /// The Wi-Fi networks that are heard now.
    fn wifi_scan(&self) -> Result<Vec<paritasd::wifi::HeardNetwork>, String> {
        Err(paritasd::wifi::NOT_MANAGED.into())
    }
    /// Joins one, or leaves it.
    fn act_on_wifi(&self, _act: paritasd::wifi::WifiAct) -> Result<String, String> {
        Err(paritasd::wifi::NOT_MANAGED.into())
    }
    /// How disks spin up.
    fn spin_up(&self) -> Result<paritasd::spinup::SpinUpInfo, String> {
        Err("needs Linux".into())
    }
    /// Changes how disks spin up.
    fn set_spin_up(&self, _settings: paritasd::spinup::SpinUpSettings) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Who may reach the server.
    fn allowlist(&self) -> Result<paritasd::allowlist::AllowlistInfo, String> {
        Err(paritasd::allowlist::NOT_MANAGED.into())
    }
    /// Changes who may reach the server.
    fn set_allowlist(
        &self,
        _settings: paritasd::allowlist::AllowlistSettings,
    ) -> Result<String, String> {
        Err(paritasd::allowlist::NOT_MANAGED.into())
    }
    /// Turns Tailscale on or off, or changes what it does.
    fn set_tailscale(
        &self,
        _settings: paritasd::tailscale::TailscaleSettings,
    ) -> Result<String, String> {
        Err(paritasd::tailscale::NOT_MANAGED.into())
    }
    /// Logs the server in to a Tailscale network, or, without `login`, out.
    fn tailscale_login(&self, _login: bool, _key: Option<String>) -> Result<String, String> {
        Err(paritasd::tailscale::NOT_MANAGED.into())
    }
    /// Changes the disk of a member that is in use for another.
    fn change_disk(&self, _member: &str, _disk: &Path, _erase: bool) -> Result<String, String> {
        Err("this server cannot change disks".into())
    }
    /// Ends that before it is done, in the array called `array` if there are
    /// several.
    fn cancel_change(&self, _array: Option<String>) -> Result<String, String> {
        Err("this server cannot change disks".into())
    }
    /// Erases an unassigned disk (the one with that serial number, if one is
    /// given), or a data disk's filesystem.
    fn erase(&self, _disk: &str, _confirm: &str, _serial: Option<&str>) -> Result<String, String> {
        Err("this server cannot erase disks".into())
    }
    /// Has a disk become a copy of the boot stick.
    fn copy_stick(
        &self,
        _disk: &Path,
        _confirm: &str,
        _serial: Option<&str>,
    ) -> Result<String, String> {
        Err("this server did not start from a Paritas boot drive".into())
    }
    /// Has a data disk use the rest of its disk, or ends that.
    fn grow(&self, _member: &str, _cancel: bool) -> Result<String, String> {
        Err("this server cannot make disks larger".into())
    }
    /// The checksums of the files on the data disks.
    fn checksums(&self) -> Result<paritasd::sums::SumsInfo, String> {
        Err("the array's server has no checksums".into())
    }
    /// Has them compared, or changes when they are.
    fn checksums_act(
        &self,
        _action: &str,
        _every_days: Option<u32>,
        _path: Option<String>,
    ) -> Result<String, String> {
        Err("the array's server has no checksums".into())
    }
    /// The snapshots of a share.
    fn snapshots(&self, _share: &str) -> Result<paritasd::snapshots::ShareSnapshots, String> {
        Err("the array's server has no snapshots".into())
    }
    /// Takes one, called `label`, or removes the one of `time`.
    fn snapshots_act(
        &self,
        _share: &str,
        _action: &str,
        _label: Option<String>,
        _time: Option<u64>,
    ) -> Result<String, String> {
        Err("the array's server has no snapshots".into())
    }
    /// The SAS cards, and what is there to update them.
    fn sas(&self) -> Result<paritasd::sas::SasInfo, String> {
        Err(paritasd::sas::NOT_MANAGED.into())
    }
    /// Takes Broadcom's files from a folder.
    fn take_sas_files(&self, _folder: &str) -> Result<String, String> {
        Err(paritasd::sas::NOT_MANAGED.into())
    }
    /// Forgets one of them.
    fn remove_sas_file(&self, _name: &str) -> Result<String, String> {
        Err(paritasd::sas::NOT_MANAGED.into())
    }
    /// Updates a card's firmware.
    fn update_sas_card(
        &self,
        _slot: &str,
        _firmware: &str,
        _bios: Option<String>,
    ) -> Result<String, String> {
        Err(paritasd::sas::NOT_MANAGED.into())
    }
    /// The UPS, as it is.
    fn ups(&self) -> Result<paritasd::ups::UpsInfo, String> {
        Err(paritasd::ups::NOT_MANAGED.into())
    }
    /// Watches a UPS, or not, or changes when the server shuts down.
    fn set_ups(&self, _settings: paritasd::ups::UpsSettings) -> Result<String, String> {
        Err(paritasd::ups::NOT_MANAGED.into())
    }
    /// What the server was doing of late.
    fn history(
        &self,
        _range: paritasd::history::Range,
    ) -> Result<paritasd::history::HistoryInfo, String> {
        Err("the array's server does not keep what it was doing".into())
    }
    /// What each container and virtual machine takes now.
    fn usage(&self) -> Result<paritasd::usage::UsageInfo, String> {
        Err("the array's server does not tell what containers and machines take".into())
    }
    /// The connections to other computers.
    fn transfers(&self) -> Result<paritasd::transfers::TransfersInfo, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Keeps a connection.
    fn save_connection(&self, _c: paritasd::transfers::Connection) -> Result<String, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Forgets a connection.
    fn forget_connection(&self, _name: &str) -> Result<String, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Makes this server an SSH key.
    fn make_transfer_key(&self) -> Result<String, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Asks a computer for its SSH host keys.
    fn identify_host(
        &self,
        _host: &str,
        _port: Option<u16>,
    ) -> Result<paritasd::transfers::HostKeys, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Lists a folder on another computer.
    fn list_remote(
        &self,
        _remote: paritasd::transfers::Remote,
        _password: Option<String>,
        _path: &str,
    ) -> Result<Vec<paritasd::transfers::RemoteEntry>, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Copies files from or to another computer.
    fn start_transfer(&self, _t: paritasd::transfers::Transfer) -> Result<String, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Keeps a transfer to do on a schedule.
    fn save_plan(&self, _plan: paritasd::plans::Plan) -> Result<String, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Forgets one.
    fn forget_plan(&self, _name: &str) -> Result<String, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// Does one now.
    fn run_plan(&self, _name: &str) -> Result<String, String> {
        Err(paritasd::transfers::NOT_MANAGED.into())
    }
    /// The virtual machines.
    fn vms(&self) -> Result<paritasd::vms::VmsInfo, String> {
        Err(paritasd::vms::NOT_MANAGED.into())
    }
    /// Turns virtual machines on or off, or chooses their data disk.
    fn set_vms(&self, _enabled: Option<bool>, _location: Option<String>) -> Result<String, String> {
        Err(paritasd::vms::NOT_MANAGED.into())
    }
    /// Makes or changes a virtual machine.
    fn save_vm(&self, _spec: paritasd::vms::VmSpec, _new: bool) -> Result<String, String> {
        Err(paritasd::vms::NOT_MANAGED.into())
    }
    /// Removes a virtual machine, and its disk if `disk`.
    fn remove_vm(&self, _name: &str, _disk: bool) -> Result<String, String> {
        Err(paritasd::vms::NOT_MANAGED.into())
    }
    /// Starts, shuts down, or otherwise acts on a virtual machine.
    fn vm_action(&self, _name: &str, _action: &str) -> Result<String, String> {
        Err(paritasd::vms::NOT_MANAGED.into())
    }
    /// The disc images in the shares.
    fn vm_images(&self) -> Result<Vec<String>, String> {
        Err(paritasd::vms::NOT_MANAGED.into())
    }
    /// Opens a running machine's screen.
    fn open_vm_screen(&self, _name: &str) -> Result<Box<dyn crate::consoles::Terminal>, String> {
        Err("needs Linux".into())
    }
    /// Every container, network and volume.
    fn docker_objects(&self) -> Result<paritasd::docker_objects::DockerObjects, String> {
        Err(DOCKER_HERE.into())
    }
    /// A container in detail.
    fn container_detail(
        &self,
        _name: &str,
    ) -> Result<paritasd::docker_objects::ContainerDetail, String> {
        Err(DOCKER_HERE.into())
    }
    /// Starts, stops, restarts, kills, pauses, resumes or removes a
    /// container.
    fn container_action(&self, _name: &str, _action: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// A container's log, its last `lines`.
    fn container_logs(&self, _name: &str, _lines: u32) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Makes a Docker network.
    fn create_network(
        &self,
        _network: &paritasd::docker_objects::NewNetwork,
    ) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Removes a Docker network.
    fn remove_network(&self, _name: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Makes a Docker volume.
    fn create_volume(&self, _name: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Removes a Docker volume.
    fn remove_volume(&self, _name: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Every Docker image, and what they take.
    fn docker_images(&self) -> Result<paritasd::docker_images::DockerImages, String> {
        Err(DOCKER_HERE.into())
    }
    /// Removes a Docker image no container was made from.
    fn remove_image(&self, _id: &str) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Removes the Docker images updates left, or every unused one.
    fn prune_images(&self, _all: bool) -> Result<String, String> {
        Err(DOCKER_HERE.into())
    }
    /// Opens a terminal running a shell in a container.
    fn open_container_console(
        &self,
        _name: &str,
        _root: bool,
        _cols: u16,
        _rows: u16,
    ) -> Result<Box<dyn crate::consoles::Terminal>, String> {
        Err(DOCKER_HERE.into())
    }
    /// Sets root's password.
    /// Sets the system clock, in seconds since 1970.
    fn set_clock(&self, _time: u64) -> Result<String, String> {
        Err("not supported".into())
    }
    fn set_root_password(&self, _password: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// The notifications kept.
    fn notifications(&self) -> Result<NotificationList, String> {
        Err("needs Linux".into())
    }
    /// Marks notifications read: those numbered `ids`, or all.
    fn read_notifications(&self, _ids: Option<Vec<u64>>) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Empties the notification history.
    fn clear_notifications(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Where notifications are sent, secrets hidden.
    fn notify_settings(&self) -> Result<NotifyInfo, String> {
        Err("needs Linux".into())
    }
    /// Changes where notifications are sent.
    fn set_notify_settings(&self, _settings: Settings) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Sends a test notification with `settings`, or those saved.
    fn test_notify(&self, _settings: Option<Settings>) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// The web page's preferences kept on the server.
    fn web_prefs(&self) -> Result<WebPrefs, String> {
        Err("needs Linux".into())
    }
    /// Replaces the web page's preferences.
    fn set_web_prefs(&self, _prefs: WebPrefs) -> Result<WebPrefs, String> {
        Err("needs Linux".into())
    }
    /// A member's disk in detail.
    fn disk_detail(&self, _member: &str) -> Result<DiskDetail, String> {
        Err("needs Linux".into())
    }
    /// The USB stick the system starts from, and its backups.
    fn stick(&self) -> Result<paritasd::stick::StickStatus, String> {
        Ok(paritasd::stick::StickStatus::default())
    }
    /// Backs up the stick's settings to the array.
    fn backup_stick(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// The stick's settings, as a tar archive.
    fn stick_archive(&self) -> Result<Vec<u8>, String> {
        Err("needs Linux".into())
    }
    /// Puts the settings of a backup on the array on the stick.
    fn restore_stick(
        &self,
        _path: &std::path::Path,
        _parts: Vec<paritasd::stick::Part>,
    ) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Restarts the system (the Paritas OS only).
    fn restart(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Turns the system off (the Paritas OS only).
    fn turn_off(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Where updating Paritas OS stands.
    fn update(&self) -> Result<paritasd::update::UpdateStatus, String> {
        Err("needs Linux".into())
    }
    /// The releases published.
    fn releases(&self) -> Result<Vec<paritasd::update::Release>, String> {
        Err("needs Linux".into())
    }
    /// Starts installing a published version, or a release zip on this
    /// system (even unsigned, with `allow_unsigned`).
    fn install_update(
        &self,
        _version: Option<String>,
        _file: Option<PathBuf>,
        _allow_unsigned: bool,
    ) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Makes the previous version the one that starts.
    fn roll_back_update(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Sets how long disks stay idle before they spin down (see
    /// [`Request::SetSpinDown`]).
    fn set_spin_down(&self, _disks: Vec<String>, _minutes: Option<u32>) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Checks or repairs a data disk's filesystem (see
    /// [`Request::CheckFilesystem`]).
    fn check_filesystem(
        &self,
        _member: &str,
        _repair: bool,
        _drop_log: bool,
    ) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Gives a share another name.
    fn rename_share(&self, _name: &str, _to: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Puts things in a share's recycle bin back (see
    /// [`Request::PutBackRecycled`]).
    fn put_back_recycled(&self, _share: &str, _items: Vec<String>) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Empties a share's recycle bin.
    fn empty_recycle_bin(&self, _share: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Has what shares hold counted (see [`Request::MeasureShares`]).
    fn measure_shares(&self, _shares: Vec<String>) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Spins disks of the running array down now.
    fn spin_down_now(&self, _disks: Vec<String>) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// The logs kept on the stick (see [`paritasd::logs`]), newest first.
    fn logs(&self) -> Result<Vec<paritasd::logs::LogFile>, String> {
        Err("needs Linux".into())
    }
    /// A kept log's file, by name.
    fn log_file(&self, _name: &str) -> Result<Vec<u8>, String> {
        Err("needs Linux".into())
    }
    /// This boot's log so far.
    fn current_log(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Where an uploaded release is kept until it is installed: a folder
    /// of the web server's own, in memory.
    fn upload_dir(&self) -> Option<PathBuf> {
        None
    }
    /// Starts a self-test on a member's disk, or stops it.
    /// The hardware: the system, its PCI and USB devices (Hardware pages).
    fn hardware(&self) -> Result<paritasd::hardware::Hardware, String> {
        Err(HARDWARE_HERE.into())
    }
    /// What each disk is attached to (Storage › Array).
    fn drives(&self) -> Result<paritasd::topology::Topology, String> {
        Err(HARDWARE_HERE.into())
    }
    /// The deleted files that were found (Tools › Deleted Files).
    fn undelete(&self, _filter: &str) -> Result<paritasd::undelete::UndeletePage, String> {
        Err(HARDWARE_HERE.into())
    }
    /// Looks for them, or brings them back.
    fn undelete_act(&self, _act: paritasd::undelete::Act) -> Result<String, String> {
        Err(HARDWARE_HERE.into())
    }
    /// The files on several disks: `find` looks for them, `clean` removes the
    /// second one where both are the same, `show` says what came of it.
    fn doubles(&self, _action: &str) -> Result<paritasd::control::DoublesInfo, String> {
        Err(HARDWARE_HERE.into())
    }
    /// The files in use (Tools › Open Files).
    fn open_files(&self) -> Result<paritasd::open_files::OpenFiles, String> {
        Err(HARDWARE_HERE.into())
    }
    /// The kernel's messages (Tools › Hardware › Kernel Log).
    fn kernel_log(&self) -> Result<paritasd::hardware::KernelLog, String> {
        Err(HARDWARE_HERE.into())
    }
    /// What the diagnostics report reads on the system itself: the
    /// hardware, services and logs.
    fn diagnostics_local(&self) -> paritasd::diagnostics::Local {
        paritasd::diagnostics::Local::default()
    }
    fn self_test(&self, _member: &str, _test: SelfTest) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Acknowledges a member disk's warning counts, or forgets that.
    fn acknowledge_health(&self, _member: &str, _undo: bool) -> Result<String, String> {
        Err("needs Linux".into())
    }
}

/// The control socket of `paritas serve`.
#[derive(Clone, Debug)]
pub struct SocketBackend {
    path: PathBuf,
}

impl SocketBackend {
    /// The socket at `path`.
    pub fn new(path: impl Into<PathBuf>) -> SocketBackend {
        SocketBackend { path: path.into() }
    }
}

#[cfg(unix)]
mod socket {
    use super::*;
    use paritasd::control::{ClientError, Request, Response, request, request_with_file};

    const NOT_RUNNING: &str = "the array is not running";

    impl SocketBackend {
        /// The terminal a request opens.
        #[cfg(target_os = "linux")]
        fn terminal(&self, req: &Request) -> Result<Box<dyn crate::consoles::Terminal>, String> {
            let o = self.opened(req)?;
            let fd = o.file.take().ok_or("the server passed no terminal")?;
            paritasd::console::Terminal::new(fd)
                .map(|t| Box::new(t) as Box<dyn crate::consoles::Terminal>)
                .map_err(|e| format!("cannot use the terminal: {e}"))
        }

        /// Asks for a file: the answer, with the file.
        fn opened(&self, req: &Request) -> Result<paritasd::control::Opened, String> {
            match request_with_file(&self.path, req) {
                Ok(Response::Opened(o)) => Ok(o),
                Ok(Response::Error(why)) => Err(why),
                Ok(other) => Err(unexpected(&other)),
                Err(ClientError::NotRunning) => Err("paritas serve is not running".into()),
                Err(e) => Err(e.to_string()),
            }
        }

        fn ask(&self, req: &Request) -> Result<Option<Response>, String> {
            match request(&self.path, req) {
                Ok(r) => Ok(Some(r)),
                Err(ClientError::NotRunning) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        }

        fn prefs_answer(&self, req: &Request) -> Result<WebPrefs, String> {
            match self.ask(req)? {
                Some(Response::WebPrefs(p)) => Ok(p),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn done(&self, req: &Request) -> Result<String, String> {
            match self.ask(req)? {
                Some(Response::Done(message)) => Ok(message),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn text(&self, req: &Request) -> Result<String, String> {
            match self.ask(req)? {
                Some(Response::Text(text)) => Ok(text),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }
    }

    /// `ask`, done with `who`'s rights only, if it is for one person.
    fn files_as(who: Option<&str>, ask: Request) -> Request {
        match who {
            None => ask,
            Some(user) => Request::FilesAs {
                user: user.into(),
                ask: Box::new(ask),
            },
        }
    }

    fn unexpected(r: &Response) -> String {
        format!("unexpected answer from paritas serve: {r:?}")
    }

    /// Has systemd do `what`, which stops the containers, the machines and the
    /// array cleanly first. Without waiting for it: the answer still has to go
    /// out.
    fn power(what: &str, done: &str) -> Result<String, String> {
        if !std::path::Path::new(paritasd::system::RELEASE).exists() {
            return Err("only the Paritas OS is turned off or restarted from here".into());
        }
        let status = std::process::Command::new("systemctl")
            .args(["--no-block", what])
            .status()
            .map_err(|e| format!("systemctl {what}: {e}"))?;
        if !status.success() {
            return Err(format!("systemctl {what}: {status}"));
        }
        Ok(done.into())
    }

    impl Backend for SocketBackend {
        fn status(&self) -> StatusResult {
            match self.ask(&Request::Status)? {
                Some(Response::Status(s)) => Ok(Some(*s)),
                Some(Response::Stopped(_)) => Ok(None),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Ok(None),
            }
        }

        fn stopped(&self) -> Result<Option<StoppedStatus>, String> {
            match self.ask(&Request::Status)? {
                Some(Response::Stopped(s)) => Ok(Some(s)),
                Some(Response::Error(why)) => Err(why),
                _ => Ok(None),
            }
        }

        fn start(&self, force: bool) -> Result<String, String> {
            self.done(&Request::Start { force })
        }

        fn disks(&self) -> Result<Vec<DiskInfo>, String> {
            match self.ask(&Request::Disks)? {
                Some(Response::Disks(d)) => Ok(d),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn trust(&self, members: Vec<String>) -> Result<String, String> {
            self.done(&Request::Trust { members })
        }

        fn parity_check(
            &self,
            action: &str,
            policy: Option<String>,
            every_days: Option<u32>,
            hours: Option<String>,
            array: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::ParityCheck {
                action: action.into(),
                policy,
                every_days,
                hours,
                array,
            })
        }

        fn add_disk(
            &self,
            disk: &Path,
            erase: bool,
            parity: bool,
            array: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::AddDisk {
                disk: disk.into(),
                erase,
                parity,
                array,
            })
        }

        fn create(
            &self,
            parity: Vec<PathBuf>,
            data: Vec<PathBuf>,
            erase: bool,
            unprotected: bool,
        ) -> Result<String, String> {
            self.done(&Request::Create {
                parity,
                data,
                erase,
                unprotected,
            })
        }

        fn replace(&self, member: &str, disk: &Path, erase: bool) -> Result<String, String> {
            self.done(&Request::Replace {
                member: member.into(),
                disk: disk.into(),
                force: erase,
            })
        }

        fn stop(&self) -> Result<String, String> {
            self.done(&Request::Stop { exit: false })
        }

        fn detach(&self, disk: &Path) -> Result<String, String> {
            self.done(&Request::Detach { disk: disk.into() })
        }

        fn rescan(&self) -> Result<String, String> {
            self.done(&Request::Rescan)
        }

        fn format(
            &self,
            member: &str,
            filesystem: &str,
            erase: bool,
            encrypt: Option<bool>,
        ) -> Result<String, String> {
            self.done(&Request::Format {
                member: member.into(),
                filesystem: Some(filesystem.into()),
                erase,
                encrypt,
            })
        }

        fn shares(&self) -> Result<Option<Vec<ShareStatus>>, String> {
            match self.ask(&Request::Shares)? {
                Some(Response::Shares(s)) => Ok(Some(s)),
                Some(Response::Error(why)) if why == paritasd::control::ARRAY_STOPPED => Ok(None),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Ok(None),
            }
        }

        fn save_share(&self, config: ShareConfig) -> Result<String, String> {
            self.done(&Request::SaveShare { config })
        }

        fn remove_share(&self, name: &str, delete_files: bool) -> Result<String, String> {
            self.done(&Request::RemoveShare {
                name: name.into(),
                delete_files,
            })
        }

        fn users(&self) -> Result<Vec<String>, String> {
            match self.ask(&Request::Users)? {
                Some(Response::Users(u)) => Ok(u),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn add_user(&self, name: &str, password: &str) -> Result<String, String> {
            self.done(&Request::AddUser {
                name: name.into(),
                password: password.into(),
            })
        }

        fn set_password(&self, name: &str, password: &str) -> Result<String, String> {
            self.done(&Request::SetPassword {
                name: name.into(),
                password: password.into(),
            })
        }

        fn remove_user(&self, name: &str) -> Result<String, String> {
            self.done(&Request::RemoveUser { name: name.into() })
        }

        fn user_shares(&self) -> Result<Option<String>, String> {
            match self.ask(&Request::UserShares)? {
                Some(Response::UserShares(s)) => Ok(s),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn set_user_shares(&self, share: Option<String>) -> Result<String, String> {
            self.done(&Request::SetUserShares { share })
        }

        fn file_roots(&self) -> Result<Vec<paritasd::files::FileRoot>, String> {
            match self.ask(&Request::FileRoots)? {
                Some(Response::FileRoots(r)) => Ok(r),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn list_files(
            &self,
            who: Option<&str>,
            place: &str,
            path: &str,
        ) -> Result<Vec<paritasd::files::FileEntry>, String> {
            let ask = Request::ListFiles {
                place: place.into(),
                path: path.into(),
            };
            match self.ask(&files_as(who, ask))? {
                Some(Response::Files(f)) => Ok(f),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn make_folder(
            &self,
            who: Option<&str>,
            place: &str,
            path: &str,
            name: &str,
        ) -> Result<String, String> {
            let ask = Request::MakeFolder {
                place: place.into(),
                path: path.into(),
                name: name.into(),
            };
            self.done(&files_as(who, ask))
        }

        fn rename_file(
            &self,
            who: Option<&str>,
            place: &str,
            path: &str,
            name: &str,
        ) -> Result<String, String> {
            let ask = Request::RenameFile {
                place: place.into(),
                path: path.into(),
                name: name.into(),
            };
            self.done(&files_as(who, ask))
        }

        fn file_op(
            &self,
            who: Option<&str>,
            op: paritasd::files::FileOp,
        ) -> Result<String, String> {
            self.done(&files_as(who, Request::FileOp { op }))
        }

        fn file_jobs(&self) -> Result<Vec<paritasd::files::FileJob>, String> {
            match self.ask(&Request::FileJobs)? {
                Some(Response::FileJobs(j)) => Ok(j),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn cancel_file_job(&self, id: u64) -> Result<String, String> {
            self.done(&Request::CancelFileJob { id })
        }

        fn open_file(
            &self,
            who: Option<&str>,
            place: &str,
            path: &str,
        ) -> Result<(crate::Reader, String, u64), String> {
            let ask = Request::OpenFile {
                place: place.into(),
                path: path.into(),
            };
            let o = self.opened(&files_as(who, ask))?;
            let file = o.file.take().ok_or("the server passed no file")?;
            Ok((Box::new(std::fs::File::from(file)), o.name, o.bytes))
        }

        fn start_upload(
            &self,
            who: Option<&str>,
            place: &str,
            path: &str,
            name: &str,
            bytes: u64,
        ) -> Result<(std::fs::File, String), String> {
            let ask = Request::StartUpload {
                place: place.into(),
                path: path.into(),
                name: name.into(),
                bytes,
            };
            let o = self.opened(&files_as(who, ask))?;
            let file = o.file.take().ok_or("the server passed no file")?;
            Ok((std::fs::File::from(file), o.name))
        }

        fn finish_upload(
            &self,
            who: Option<&str>,
            place: &str,
            temp: &str,
            name: &str,
            conflict: paritasd::files::Conflict,
        ) -> Result<String, String> {
            let ask = Request::FinishUpload {
                place: place.into(),
                temp: temp.into(),
                name: name.into(),
                conflict,
            };
            self.done(&files_as(who, ask))
        }

        fn abort_upload(
            &self,
            who: Option<&str>,
            place: &str,
            temp: &str,
        ) -> Result<String, String> {
            let ask = Request::AbortUpload {
                place: place.into(),
                temp: temp.into(),
            };
            self.done(&files_as(who, ask))
        }

        fn resume_upload(
            &self,
            who: Option<&str>,
            place: &str,
            temp: &str,
        ) -> Result<(std::fs::File, u64), String> {
            let ask = Request::ResumeUpload {
                place: place.into(),
                temp: temp.into(),
            };
            let o = self.opened(&files_as(who, ask))?;
            let file = o.file.take().ok_or("the server passed no file")?;
            Ok((std::fs::File::from(file), o.bytes))
        }

        fn undo_file_job(&self, who: Option<&str>, id: u64) -> Result<String, String> {
            self.done(&files_as(who, Request::UndoFileJob { id }))
        }

        fn locate_file(
            &self,
            place: &str,
            path: &str,
        ) -> Result<Vec<paritasd::files::FileRoot>, String> {
            let req = Request::LocateFile {
                place: place.into(),
                path: path.into(),
            };
            match self.ask(&req)? {
                Some(Response::FileRoots(r)) => Ok(r),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn open_zip(
            &self,
            who: Option<&str>,
            place: &str,
            items: &[String],
        ) -> Result<(crate::Reader, String), String> {
            let ask = Request::OpenZip {
                place: place.into(),
                items: items.to_vec(),
            };
            let o = self.opened(&files_as(who, ask))?;
            let file = o.file.take().ok_or("the server passed no file")?;
            Ok((Box::new(std::fs::File::from(file)), o.name))
        }

        fn fetch_url(
            &self,
            place: &str,
            path: &str,
            url: &str,
            conflict: paritasd::files::Conflict,
        ) -> Result<String, String> {
            self.done(&Request::FetchUrl {
                place: place.into(),
                path: path.into(),
                url: url.into(),
                conflict,
            })
        }

        fn write_image(
            &self,
            place: &str,
            path: &str,
            disk: &Path,
            confirm: &str,
        ) -> Result<String, String> {
            self.done(&Request::WriteImage {
                place: place.into(),
                path: path.into(),
                disk: disk.into(),
                confirm: confirm.into(),
            })
        }

        fn mount_disk(&self, disk: &Path) -> Result<String, String> {
            self.done(&Request::MountDisk { disk: disk.into() })
        }

        fn unmount_disk(&self, disk: &Path) -> Result<String, String> {
            self.done(&Request::UnmountDisk { disk: disk.into() })
        }

        fn system(&self) -> Result<SystemInfo, String> {
            match self.ask(&Request::System)? {
                Some(Response::System(info)) => Ok(info),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn set_system(&self, settings: SystemSettings) -> Result<String, String> {
            self.done(&Request::SetSystem { settings })
        }

        fn confirm_network(&self) -> Result<String, String> {
            self.done(&Request::ConfirmNetwork)
        }

        fn revert_network(&self) -> Result<String, String> {
            self.done(&Request::RevertNetwork)
        }

        fn docker(&self) -> Result<paritasd::docker::DockerInfo, String> {
            match self.ask(&Request::Docker)? {
                Some(Response::Docker(info)) => Ok(info),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn set_docker(
            &self,
            enabled: Option<bool>,
            location: Option<String>,
            look_for_updates: Option<bool>,
        ) -> Result<String, String> {
            self.done(&Request::SetDocker {
                enabled,
                location,
                look_for_updates,
            })
        }

        fn set_cache(
            &self,
            disk: &Path,
            filesystem: Option<String>,
            erase: bool,
            mirror: Option<&Path>,
            encrypt: Option<bool>,
        ) -> Result<String, String> {
            self.done(&Request::SetCache {
                disk: disk.into(),
                filesystem,
                erase,
                mirror: mirror.map(Into::into),
                encrypt,
            })
        }

        fn mirror_cache(
            &self,
            disk: &Path,
            instead: Option<&Path>,
            erase: bool,
        ) -> Result<String, String> {
            self.done(&Request::MirrorCache {
                disk: disk.into(),
                instead: instead.map(Into::into),
                erase,
            })
        }

        fn remove_cache(&self, force: bool) -> Result<String, String> {
            self.done(&Request::RemoveCache { force })
        }

        fn set_cache_settings(
            &self,
            min_free: Option<u64>,
            mover_at: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::SetCacheSettings { min_free, mover_at })
        }

        fn mover(&self, action: &str) -> Result<String, String> {
            self.done(&Request::Mover {
                action: action.into(),
            })
        }

        fn empty_disk(
            &self,
            action: &str,
            disk: Option<String>,
            to: Vec<String>,
            order: Option<String>,
            share: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::Empty {
                action: action.into(),
                disk,
                to,
                order,
                share,
            })
        }

        fn take_out(&self, disk: &str) -> Result<String, String> {
            self.done(&Request::TakeOut {
                disk: disk.into(),
                with_files: false,
            })
        }

        fn compose_file(&self, name: &str) -> Result<String, String> {
            self.text(&Request::ComposeFile { name: name.into() })
        }

        fn project_env(&self, name: &str) -> Result<String, String> {
            self.text(&Request::ProjectEnv { name: name.into() })
        }

        fn look_for_images(&self) -> Result<String, String> {
            self.done(&Request::LookForImages)
        }

        fn set_registry(
            &self,
            registry: paritasd::docker_registries::NewRegistry,
        ) -> Result<String, String> {
            self.done(&Request::SetRegistry { registry })
        }

        fn remove_registry(&self, address: &str) -> Result<String, String> {
            self.done(&Request::RemoveRegistry {
                address: address.into(),
            })
        }

        fn save_project(
            &self,
            name: &str,
            compose: &str,
            env: Option<&str>,
            autostart: Option<bool>,
        ) -> Result<String, String> {
            self.done(&Request::SaveProject {
                name: name.into(),
                compose: compose.into(),
                env: env.map(str::to_string),
                autostart,
            })
        }

        fn remove_project(&self, name: &str) -> Result<String, String> {
            self.done(&Request::RemoveProject { name: name.into() })
        }

        fn project_action(&self, name: &str, action: &str) -> Result<String, String> {
            self.done(&Request::ProjectAction {
                name: name.into(),
                action: action.into(),
            })
        }

        fn project_logs(&self, name: &str, lines: u32) -> Result<String, String> {
            self.text(&Request::ProjectLogs {
                name: name.into(),
                lines: Some(lines),
            })
        }

        fn set_self_tests(&self, every_days: u32) -> Result<String, String> {
            self.done(&Request::SetSelfTests { every_days })
        }

        #[cfg(target_os = "linux")]
        fn open_console(
            &self,
            cols: u16,
            rows: u16,
        ) -> Result<Box<dyn crate::consoles::Terminal>, String> {
            self.terminal(&Request::OpenConsole { cols, rows })
        }

        fn packages(&self) -> Result<paritasd::packages::PackagesInfo, String> {
            match self.ask(&Request::Packages)? {
                Some(Response::Packages(p)) => Ok(p),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn set_package(&self, name: &str, installed: bool) -> Result<String, String> {
            let name = name.into();
            self.done(&if installed {
                Request::InstallPackage { name }
            } else {
                Request::RemovePackage { name }
            })
        }

        fn change_disk(&self, member: &str, disk: &Path, erase: bool) -> Result<String, String> {
            self.done(&Request::ChangeDisk {
                member: member.into(),
                disk: disk.into(),
                erase,
            })
        }

        fn cancel_change(&self, array: Option<String>) -> Result<String, String> {
            self.done(&Request::CancelChange { array })
        }

        fn erase(&self, disk: &str, confirm: &str, serial: Option<&str>) -> Result<String, String> {
            self.done(&Request::Erase {
                disk: disk.into(),
                confirm: confirm.into(),
                serial: serial.map(str::to_string),
            })
        }

        fn copy_stick(
            &self,
            disk: &Path,
            confirm: &str,
            serial: Option<&str>,
        ) -> Result<String, String> {
            self.done(&Request::CopyStick {
                disk: disk.into(),
                confirm: confirm.into(),
                serial: serial.map(str::to_string),
            })
        }

        fn grow(&self, member: &str, cancel: bool) -> Result<String, String> {
            self.done(&Request::Grow {
                member: member.into(),
                cancel,
            })
        }

        fn checksums(&self) -> Result<paritasd::sums::SumsInfo, String> {
            match self.ask(&Request::Checksums)? {
                Some(Response::Checksums(s)) => Ok(*s),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn checksums_act(
            &self,
            action: &str,
            every_days: Option<u32>,
            path: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::ChecksumsAct {
                action: action.into(),
                every_days,
                path,
            })
        }

        fn snapshots(&self, share: &str) -> Result<paritasd::snapshots::ShareSnapshots, String> {
            match self.ask(&Request::Snapshots {
                share: share.into(),
            })? {
                Some(Response::Snapshots(s)) => Ok(s),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn snapshots_act(
            &self,
            share: &str,
            action: &str,
            label: Option<String>,
            time: Option<u64>,
        ) -> Result<String, String> {
            self.done(&Request::SnapshotsAct {
                share: share.into(),
                action: action.into(),
                label,
                time,
            })
        }

        fn sas(&self) -> Result<paritasd::sas::SasInfo, String> {
            match self.ask(&Request::Sas)? {
                Some(Response::Sas(s)) => Ok(*s),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn take_sas_files(&self, folder: &str) -> Result<String, String> {
            self.done(&Request::TakeSasFiles {
                folder: folder.into(),
            })
        }

        fn remove_sas_file(&self, name: &str) -> Result<String, String> {
            self.done(&Request::RemoveSasFile { name: name.into() })
        }

        fn update_sas_card(
            &self,
            slot: &str,
            firmware: &str,
            bios: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::UpdateSasCard {
                slot: slot.into(),
                firmware: firmware.into(),
                bios,
            })
        }

        fn ups(&self) -> Result<paritasd::ups::UpsInfo, String> {
            match self.ask(&Request::Ups)? {
                Some(Response::Ups(u)) => Ok(*u),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn set_ups(&self, settings: paritasd::ups::UpsSettings) -> Result<String, String> {
            self.done(&Request::SetUps { settings })
        }

        fn history(
            &self,
            range: paritasd::history::Range,
        ) -> Result<paritasd::history::HistoryInfo, String> {
            match self.ask(&Request::History { range })? {
                Some(Response::History(h)) => Ok(*h),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn usage(&self) -> Result<paritasd::usage::UsageInfo, String> {
            match self.ask(&Request::Usage)? {
                Some(Response::Usage(u)) => Ok(u),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn acme(&self) -> Result<paritasd::acme::AcmeInfo, String> {
            match self.ask(&Request::Acme)? {
                Some(Response::Acme(a)) => Ok(a),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn set_acme(&self, settings: paritasd::acme::AcmeSettings) -> Result<String, String> {
            self.done(&Request::SetAcme { settings })
        }

        fn forget_acme(&self) -> Result<String, String> {
            self.done(&Request::ForgetAcme)
        }

        fn mirror(&self, ask: Request) -> Result<serde_json::Value, String> {
            use serde_json::json;
            match self.ask(&ask)? {
                Some(Response::MirrorSending(i)) => Ok(json!(i)),
                Some(Response::MirrorReceiving(i)) => Ok(json!(i)),
                Some(Response::MirrorVersions(v)) => Ok(json!(v)),
                Some(Response::MirrorKey(t) | Response::MirrorInvitation(t)) => Ok(json!(t)),
                Some(Response::Done(words)) => Ok(json!({ "done": words })),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn spin_up(&self) -> Result<paritasd::spinup::SpinUpInfo, String> {
            match self.ask(&Request::SpinUp)? {
                Some(Response::SpinUp(s)) => Ok(*s),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn set_spin_up(
            &self,
            settings: paritasd::spinup::SpinUpSettings,
        ) -> Result<String, String> {
            self.done(&Request::SetSpinUp { settings })
        }

        fn allowlist(&self) -> Result<paritasd::allowlist::AllowlistInfo, String> {
            match self.ask(&Request::Allowlist)? {
                Some(Response::Allowlist(a)) => Ok(*a),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn set_allowlist(
            &self,
            settings: paritasd::allowlist::AllowlistSettings,
        ) -> Result<String, String> {
            self.done(&Request::SetAllowlist { settings })
        }

        fn undelete(&self, filter: &str) -> Result<paritasd::undelete::UndeletePage, String> {
            let filter = filter.to_owned();
            match self.ask(&Request::Undelete { filter })? {
                Some(Response::Undelete(page)) => Ok(*page),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn undelete_act(&self, act: paritasd::undelete::Act) -> Result<String, String> {
            self.done(&Request::UndeleteAct { act })
        }

        fn doubles(&self, action: &str) -> Result<paritasd::control::DoublesInfo, String> {
            let action = action.to_owned();
            match self.ask(&Request::Doubles { action })? {
                Some(Response::Doubles(info)) => Ok(info),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn open_files(&self) -> Result<paritasd::open_files::OpenFiles, String> {
            match self.ask(&Request::OpenFiles)? {
                Some(Response::OpenFiles(o)) => Ok(o),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn arrays(&self) -> Result<Vec<paritasd::arrays::ArrayInfo>, String> {
            match self.ask(&Request::Arrays)? {
                Some(Response::Arrays(a)) => Ok(a),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn encryption(&self) -> Result<paritasd::crypt::EncryptionInfo, String> {
            match self.ask(&Request::Encryption)? {
                Some(Response::Encryption(e)) => Ok(e),
                Some(Response::Error(e)) => Err(e),
                Some(_) => Err("unexpected answer from paritas serve".into()),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn act_on_encryption(&self, act: paritasd::crypt::Act) -> Result<EncryptionDone, String> {
            match self.ask(&Request::ActOnEncryption { act })? {
                Some(Response::Done(said)) => Ok(EncryptionDone::Said(said)),
                Some(Response::RecoveryKey(key)) => Ok(EncryptionDone::RecoveryKey(key)),
                Some(Response::Error(e)) => Err(e),
                Some(_) => Err("unexpected answer from paritas serve".into()),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn pools(&self) -> Result<Vec<paritasd::pools::PoolStatus>, String> {
            match self.ask(&Request::Pools)? {
                Some(Response::Pools(p)) => Ok(p),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn act_on_pool(&self, pool: &str, act: paritasd::pools::PoolAct) -> Result<String, String> {
            self.done(&Request::ActOnPool {
                pool: pool.into(),
                act,
            })
        }

        fn act_on_array(
            &self,
            action: &str,
            array: &str,
            name: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::ActOnArray {
                action: action.into(),
                array: array.into(),
                name,
            })
        }

        fn remotes(&self) -> Result<paritasd::remotes::RemotesInfo, String> {
            match self.ask(&Request::Remotes)? {
                Some(Response::Remotes(r)) => Ok(*r),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn save_remote(
            &self,
            share: paritasd::remotes::RemoteShare,
            was: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::SaveRemote { share, was })
        }

        fn act_on_remote(
            &self,
            name: &str,
            action: paritasd::remotes::RemoteAction,
        ) -> Result<String, String> {
            let name = name.to_owned();
            self.done(&Request::ActOnRemote { name, action })
        }

        fn wifi(&self) -> Result<paritasd::wifi::WifiInfo, String> {
            match self.ask(&Request::Wifi)? {
                Some(Response::Wifi(w)) => Ok(*w),
                Some(Response::Error(e)) => Err(e),
                Some(_) => Err("unexpected answer from paritas serve".into()),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn wifi_scan(&self) -> Result<Vec<paritasd::wifi::HeardNetwork>, String> {
            let act = paritasd::wifi::WifiAct::Scan;
            match self.ask(&Request::ActOnWifi { act })? {
                Some(Response::WifiNetworks(found)) => Ok(found),
                Some(Response::Error(e)) => Err(e),
                Some(_) => Err("unexpected answer from paritas serve".into()),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn act_on_wifi(&self, act: paritasd::wifi::WifiAct) -> Result<String, String> {
            self.done(&Request::ActOnWifi { act })
        }

        fn tailscale(&self) -> Result<paritasd::tailscale::TailscaleInfo, String> {
            match self.ask(&Request::Tailscale)? {
                Some(Response::Tailscale(t)) => Ok(*t),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn set_tailscale(
            &self,
            settings: paritasd::tailscale::TailscaleSettings,
        ) -> Result<String, String> {
            self.done(&Request::SetTailscale { settings })
        }

        fn tailscale_login(&self, login: bool, key: Option<String>) -> Result<String, String> {
            self.done(&if login {
                Request::TailscaleLogin { key }
            } else {
                Request::TailscaleLogout
            })
        }

        fn transfers(&self) -> Result<paritasd::transfers::TransfersInfo, String> {
            match self.ask(&Request::Transfers)? {
                Some(Response::Transfers(t)) => Ok(t),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn save_connection(
            &self,
            connection: paritasd::transfers::Connection,
        ) -> Result<String, String> {
            self.done(&Request::SaveConnection { connection })
        }

        fn forget_connection(&self, name: &str) -> Result<String, String> {
            self.done(&Request::ForgetConnection { name: name.into() })
        }

        fn save_plan(&self, plan: paritasd::plans::Plan) -> Result<String, String> {
            self.done(&Request::SavePlan { plan })
        }

        fn forget_plan(&self, name: &str) -> Result<String, String> {
            self.done(&Request::ForgetPlan { name: name.into() })
        }

        fn run_plan(&self, name: &str) -> Result<String, String> {
            self.done(&Request::RunPlan { name: name.into() })
        }

        fn make_transfer_key(&self) -> Result<String, String> {
            self.done(&Request::MakeTransferKey)
        }

        fn identify_host(
            &self,
            host: &str,
            port: Option<u16>,
        ) -> Result<paritasd::transfers::HostKeys, String> {
            let host = host.into();
            match self.ask(&Request::IdentifyHost { host, port })? {
                Some(Response::HostKeys(k)) => Ok(k),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn list_remote(
            &self,
            remote: paritasd::transfers::Remote,
            password: Option<String>,
            path: &str,
        ) -> Result<Vec<paritasd::transfers::RemoteEntry>, String> {
            match self.ask(&Request::ListRemote {
                remote,
                password,
                path: path.into(),
            })? {
                Some(Response::RemoteFiles(l)) => Ok(l),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn start_transfer(
            &self,
            transfer: paritasd::transfers::Transfer,
        ) -> Result<String, String> {
            self.done(&Request::StartTransfer { transfer })
        }

        fn vms(&self) -> Result<paritasd::vms::VmsInfo, String> {
            match self.ask(&Request::Vms)? {
                Some(Response::Vms(v)) => Ok(*v),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn set_vms(
            &self,
            enabled: Option<bool>,
            location: Option<String>,
        ) -> Result<String, String> {
            self.done(&Request::SetVms { enabled, location })
        }

        fn save_vm(&self, spec: paritasd::vms::VmSpec, new: bool) -> Result<String, String> {
            self.done(&Request::SaveVm { spec, new })
        }

        fn remove_vm(&self, name: &str, disk: bool) -> Result<String, String> {
            self.done(&Request::RemoveVm {
                name: name.into(),
                disk,
            })
        }

        fn vm_action(&self, name: &str, action: &str) -> Result<String, String> {
            self.done(&Request::VmAction {
                name: name.into(),
                action: action.into(),
            })
        }

        fn vm_images(&self) -> Result<Vec<String>, String> {
            match self.ask(&Request::VmImages)? {
                Some(Response::VmImages(v)) => Ok(v),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        #[cfg(target_os = "linux")]
        fn open_vm_screen(&self, name: &str) -> Result<Box<dyn crate::consoles::Terminal>, String> {
            let o = self.opened(&Request::OpenVmScreen { name: name.into() })?;
            let fd = o.file.take().ok_or("the server passed no screen")?;
            Ok(Box::new(crate::consoles::Screen(fd.into())))
        }

        fn docker_objects(&self) -> Result<paritasd::docker_objects::DockerObjects, String> {
            match self.ask(&Request::DockerObjects)? {
                Some(Response::DockerObjects(o)) => Ok(o),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn container_detail(
            &self,
            name: &str,
        ) -> Result<paritasd::docker_objects::ContainerDetail, String> {
            match self.ask(&Request::ContainerDetail { name: name.into() })? {
                Some(Response::ContainerDetail(d)) => Ok(*d),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn container_action(&self, name: &str, action: &str) -> Result<String, String> {
            self.done(&Request::ContainerAction {
                name: name.into(),
                action: action.into(),
            })
        }

        fn container_logs(&self, name: &str, lines: u32) -> Result<String, String> {
            self.text(&Request::ContainerLogs {
                name: name.into(),
                lines: Some(lines),
            })
        }

        fn create_network(
            &self,
            network: &paritasd::docker_objects::NewNetwork,
        ) -> Result<String, String> {
            self.done(&Request::CreateNetwork {
                network: network.clone(),
            })
        }

        fn remove_network(&self, name: &str) -> Result<String, String> {
            self.done(&Request::RemoveNetwork { name: name.into() })
        }

        fn create_volume(&self, name: &str) -> Result<String, String> {
            self.done(&Request::CreateVolume { name: name.into() })
        }

        fn remove_volume(&self, name: &str) -> Result<String, String> {
            self.done(&Request::RemoveVolume { name: name.into() })
        }

        fn docker_images(&self) -> Result<paritasd::docker_images::DockerImages, String> {
            match self.ask(&Request::DockerImages)? {
                Some(Response::DockerImages(i)) => Ok(i),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn remove_image(&self, id: &str) -> Result<String, String> {
            self.done(&Request::RemoveImage { id: id.into() })
        }

        fn prune_images(&self, all: bool) -> Result<String, String> {
            self.done(&Request::PruneImages { all })
        }

        #[cfg(target_os = "linux")]
        fn open_container_console(
            &self,
            name: &str,
            root: bool,
            cols: u16,
            rows: u16,
        ) -> Result<Box<dyn crate::consoles::Terminal>, String> {
            self.terminal(&Request::OpenContainerConsole {
                name: name.into(),
                root,
                cols,
                rows,
            })
        }

        fn set_clock(&self, time: u64) -> Result<String, String> {
            self.done(&Request::SetClock { time })
        }
        fn set_root_password(&self, password: &str) -> Result<String, String> {
            self.done(&Request::SetRootPassword {
                password: password.into(),
            })
        }

        fn notifications(&self) -> Result<NotificationList, String> {
            match self.ask(&Request::Notifications)? {
                Some(Response::Notifications(list)) => Ok(list),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn read_notifications(&self, ids: Option<Vec<u64>>) -> Result<String, String> {
            self.done(&Request::ReadNotifications { ids })
        }

        fn clear_notifications(&self) -> Result<String, String> {
            self.done(&Request::ClearNotifications)
        }

        fn notify_settings(&self) -> Result<NotifyInfo, String> {
            match self.ask(&Request::NotifySettings)? {
                Some(Response::NotifySettings(info)) => Ok(info),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn set_notify_settings(&self, settings: Settings) -> Result<String, String> {
            self.done(&Request::SetNotifySettings { settings })
        }

        fn test_notify(&self, settings: Option<Settings>) -> Result<String, String> {
            self.done(&Request::TestNotify { settings })
        }

        fn web_prefs(&self) -> Result<WebPrefs, String> {
            self.prefs_answer(&Request::WebPrefs)
        }

        fn stick(&self) -> Result<paritasd::stick::StickStatus, String> {
            match self.ask(&Request::Stick)? {
                Some(Response::Stick(s)) => Ok(s),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                // Without the server: the stick still, without backups.
                None => Ok(paritasd::stick::status(None)),
            }
        }

        fn backup_stick(&self) -> Result<String, String> {
            self.done(&Request::BackupStick)
        }

        fn check_filesystem(
            &self,
            member: &str,
            repair: bool,
            drop_log: bool,
        ) -> Result<String, String> {
            self.done(&Request::CheckFilesystem {
                member: member.into(),
                repair,
                drop_log,
            })
        }

        fn rename_share(&self, name: &str, to: &str) -> Result<String, String> {
            self.done(&Request::RenameShare {
                name: name.into(),
                to: to.into(),
            })
        }

        fn restore_stick(
            &self,
            path: &std::path::Path,
            parts: Vec<paritasd::stick::Part>,
        ) -> Result<String, String> {
            self.done(&Request::RestoreStick {
                path: path.to_path_buf(),
                parts,
            })
        }

        fn restart(&self) -> Result<String, String> {
            power("reboot", "the system is restarting")
        }

        fn turn_off(&self) -> Result<String, String> {
            power(
                "poweroff",
                "the system is turning off: wait until its light is out before you unplug it",
            )
        }

        fn update(&self) -> Result<paritasd::update::UpdateStatus, String> {
            match self.ask(&Request::Update)? {
                Some(Response::Update(s)) => Ok(s),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn releases(&self) -> Result<Vec<paritasd::update::Release>, String> {
            match self.ask(&Request::UpdateReleases)? {
                Some(Response::Releases(r)) => Ok(r),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn install_update(
            &self,
            version: Option<String>,
            file: Option<PathBuf>,
            allow_unsigned: bool,
        ) -> Result<String, String> {
            self.done(&Request::InstallUpdate {
                version,
                file,
                allow_unsigned,
            })
        }

        fn roll_back_update(&self) -> Result<String, String> {
            self.done(&Request::RollBackUpdate)
        }

        fn set_spin_down(
            &self,
            disks: Vec<String>,
            minutes: Option<u32>,
        ) -> Result<String, String> {
            self.done(&Request::SetSpinDown { disks, minutes })
        }

        fn put_back_recycled(&self, share: &str, items: Vec<String>) -> Result<String, String> {
            self.done(&Request::PutBackRecycled {
                share: share.into(),
                items,
            })
        }

        fn empty_recycle_bin(&self, share: &str) -> Result<String, String> {
            self.done(&Request::EmptyRecycleBin {
                share: share.into(),
            })
        }

        fn measure_shares(&self, shares: Vec<String>) -> Result<String, String> {
            self.done(&Request::MeasureShares { shares })
        }

        fn spin_down_now(&self, disks: Vec<String>) -> Result<String, String> {
            self.done(&Request::SpinDownNow { disks })
        }

        // The web server runs on the same system, as root: it reads the
        // stick and the journal itself.
        fn logs(&self) -> Result<Vec<paritasd::logs::LogFile>, String> {
            Ok(paritasd::logs::list(std::path::Path::new(
                paritasd::logs::DIR,
            )))
        }

        fn log_file(&self, name: &str) -> Result<Vec<u8>, String> {
            paritasd::logs::read(std::path::Path::new(paritasd::logs::DIR), name)
        }

        fn current_log(&self) -> Result<String, String> {
            paritasd::logs::current(100_000)
        }

        fn hardware(&self) -> Result<paritasd::hardware::Hardware, String> {
            Ok(paritasd::hardware::read())
        }

        fn drives(&self) -> Result<paritasd::topology::Topology, String> {
            Ok(paritasd::topology::read())
        }

        fn kernel_log(&self) -> Result<paritasd::hardware::KernelLog, String> {
            paritasd::hardware::kernel_log()
        }

        fn diagnostics_local(&self) -> paritasd::diagnostics::Local {
            paritasd::diagnostics::Local::gather()
        }

        fn upload_dir(&self) -> Option<PathBuf> {
            // CacheDirectory= of paritas-web.service: in memory on
            // Paritas OS.
            Some(PathBuf::from(UPLOAD_DIR))
        }

        fn stick_archive(&self) -> Result<Vec<u8>, String> {
            // The web server runs on the same system, as root.
            let config = std::path::Path::new(paritasd::system::STICK);
            if !config.is_dir() {
                return Err("this system did not start from a Paritas USB stick".into());
            }
            paritasd::stick::archive(config, "config")
                .map_err(|e| format!("{}: {e}", config.display()))
        }

        fn set_web_prefs(&self, prefs: WebPrefs) -> Result<WebPrefs, String> {
            self.prefs_answer(&Request::SetWebPrefs { prefs })
        }

        fn disk_detail(&self, member: &str) -> Result<DiskDetail, String> {
            match self.ask(&Request::DiskDetail {
                member: member.into(),
            })? {
                Some(Response::DiskDetail(d)) => Ok(d),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn self_test(&self, member: &str, test: SelfTest) -> Result<String, String> {
            self.done(&Request::SelfTest {
                member: member.into(),
                test,
            })
        }

        fn acknowledge_health(&self, member: &str, undo: bool) -> Result<String, String> {
            self.done(&Request::AcknowledgeHealth {
                member: member.into(),
                undo,
            })
        }
    }
}

#[cfg(not(unix))]
impl Backend for SocketBackend {
    fn status(&self) -> StatusResult {
        let _ = &self.path;
        Err("reading the array's state needs Linux; try --demo".into())
    }

    fn disks(&self) -> Result<Vec<DiskInfo>, String> {
        Err("needs Linux".into())
    }

    fn replace(&self, _: &str, _: &Path, _: bool) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn stop(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn detach(&self, _: &Path) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn rescan(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn format(&self, _: &str, _: &str, _: bool, _: Option<bool>) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn shares(&self) -> Result<Option<Vec<ShareStatus>>, String> {
        Err("needs Linux".into())
    }

    fn save_share(&self, _: ShareConfig) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn remove_share(&self, _: &str, _: bool) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn users(&self) -> Result<Vec<String>, String> {
        Err("needs Linux".into())
    }

    fn add_user(&self, _: &str, _: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn set_password(&self, _: &str, _: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn remove_user(&self, _: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }
}
