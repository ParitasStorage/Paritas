//! Which files of the array, its cache and the mounted remote shares are in
//! use, by whom and by what (*Tools › Open Files*, `paritas open-files`):
//! what keeps a disk awake, and what is in the way when it cannot be
//! unmounted.
//!
//! Read from `/proc`: every program's open files, by the mount that each is
//! on. A path alone does not do, as a container has a share under a name of
//! its own. A file in a share is open twice, by whoever uses it and by the
//! share's mergerfs, which has it on a disk: those are put together, and
//! mergerfs says where the file is. The kernel's NFS server has no open files
//! in `/proc`: what only mergerfs has open is used over NFS.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The most files told of; the rest are counted.
const MOST: usize = 2000;
/// `open(2)`'s flag for a folder.
const O_DIRECTORY: u32 = 0o200000;

/// The files in use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFiles {
    /// By path.
    pub files: Vec<OpenFile>,
    /// How many more there are.
    #[serde(default)]
    pub left_out: usize,
}

/// A file or folder in use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFile {
    /// Where it is: through its share, if it is in one.
    pub path: PathBuf,
    /// Its share.
    pub share: Option<String>,
    /// Its path in the share; the whole path if it is in none.
    pub name: String,
    /// The disks it is on, as far as known: `disk 1`, `cache`.
    pub places: Vec<String>,
    /// Whether it is a folder: in use too, but by nobody's reading.
    pub folder: bool,
    /// Its size, if it is a file.
    pub bytes: Option<u64>,
    /// Whether it was deleted meanwhile: its room is free once it is closed.
    pub deleted: bool,
    /// Whether somebody has it open to write.
    pub writing: bool,
    /// Who uses it.
    pub users: Vec<User>,
}

/// What kind of user a file has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Somebody over the network, with SMB.
    Smb,
    /// Another computer, with NFS.
    Nfs,
    /// A container.
    Container,
    /// A virtual machine.
    Machine,
    /// Paritas itself: the mover, a copy, a check.
    Paritas,
    /// Another program.
    Program,
}

/// Who uses a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    /// What it is.
    pub kind: Kind,
    /// The user's, container's, machine's or program's name; empty if it is
    /// not known.
    pub name: String,
    /// The computer it comes from, or the user a program runs as.
    pub from: Option<String>,
    /// The processes.
    pub pids: Vec<u32>,
}

impl User {
    /// Who it is, in words.
    pub fn words(&self) -> String {
        let from = |text: String| match &self.from {
            Some(from) => format!("{text} from {from}"),
            None => text,
        };
        match self.kind {
            Kind::Smb if self.name.is_empty() => from("SMB".into()),
            Kind::Smb => from(format!("{} over SMB", self.name)),
            Kind::Nfs => from("NFS".into()),
            Kind::Container => format!("the container {}", self.name),
            Kind::Machine => format!("the virtual machine {}", self.name),
            Kind::Paritas => "Paritas itself".into(),
            Kind::Program => match &self.from {
                Some(user) => format!("{} of {user}", self.name),
                None => self.name.clone(),
            },
        }
    }
}

/// Names that are not in `/proc`.
#[derive(Default)]
struct Names {
    /// The SMB user and computer, by the process that serves them.
    smb: HashMap<u32, (String, Option<String>)>,
    /// Containers, by their ID.
    containers: HashMap<String, String>,
}

/// A mount, as a process sees it.
#[derive(Clone, Debug)]
struct Mount {
    /// The filesystem, `0:52`.
    dev: String,
    /// The part of the filesystem that is mounted.
    root: PathBuf,
    /// Where.
    point: PathBuf,
}

/// The mounts of a `mountinfo` listing, by their ID.
fn mounts_in(mountinfo: &str) -> HashMap<u64, Mount> {
    let read = |line: &str| {
        let mut f = line.split(' ');
        let id = f.next()?.parse().ok()?;
        let dev = f.nth(1)?.to_owned();
        let root = crate::fs::unescape(f.next()?).into();
        let point = crate::fs::unescape(f.next()?).into();
        Some((id, Mount { dev, root, point }))
    };
    mountinfo.lines().filter_map(read).collect()
}

/// Joins without a slash at the end where `rest` is empty.
fn join(base: &Path, rest: &Path) -> PathBuf {
    match rest.as_os_str().is_empty() {
        true => base.to_owned(),
        false => base.join(rest),
    }
}

/// Where `target`, on `mount` of some process, is for the system: `host` has
/// the system's mounts that matter.
fn for_the_system(host: &[Mount], mount: &Mount, target: &Path) -> Option<PathBuf> {
    let inside = join(&mount.root, target.strip_prefix(&mount.point).ok()?);
    host.iter()
        .filter(|h| h.dev == mount.dev)
        .find_map(|h| Some(join(&h.point, inside.strip_prefix(&h.root).ok()?)))
}

/// The container that a process is in, by its `cgroup` file.
fn container_of(cgroup: &str) -> Option<&str> {
    cgroup.lines().find_map(|line| {
        let last = line.rsplit('/').next()?;
        let id = last.strip_prefix("docker-").unwrap_or(last);
        let id = id.strip_suffix(".scope").unwrap_or(id);
        (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
    })
}

/// The name of the virtual machine that a QEMU runs, from its command line.
fn machine_of(cmdline: &[u8]) -> Option<String> {
    let args: Vec<_> = cmdline
        .split(|b| *b == 0)
        .map(String::from_utf8_lossy)
        .collect();
    let at = args.iter().position(|a| a == "-name")?;
    let name = args.get(at + 1)?.split(',').next()?;
    Some(name.strip_prefix("guest=").unwrap_or(name).to_owned())
}

/// Who is served by which process, from `smbstatus --json`.
fn smb_sessions(json: &str) -> HashMap<u32, (String, Option<String>)> {
    let mut found: HashMap<u32, (String, Option<String>)> = HashMap::new();
    let all: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let sessions = all["sessions"].as_object().into_iter().flatten();
    for (_, s) in sessions {
        let pid = &s["server_id"]["pid"];
        let pid = pid.as_str().map_or(pid.as_u64(), |p| p.parse().ok());
        let Some(pid) = pid.and_then(|p| u32::try_from(p).ok()) else {
            continue;
        };
        let name = s["username"].as_str().unwrap_or_default();
        let from = s["remote_machine"].as_str().filter(|m| !m.is_empty());
        let one = found.entry(pid).or_default();
        // A computer may log in as several users.
        if !one.0.split(", ").any(|n| n == name) {
            one.0 = match one.0.is_empty() {
                true => name.to_owned(),
                false => format!("{}, {name}", one.0),
            };
        }
        one.1 = one.1.take().or(from.map(str::to_owned));
    }
    found
}

/// Containers by their ID, from `docker ps`'s `ID NAME` lines.
fn container_names(lines: &str) -> HashMap<String, String> {
    lines
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .collect()
}

/// The files that NFS clients have open: the end of the path, and the
/// client's address. Only NFS 4 says so.
fn nfs_opens(proc: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let clients = std::fs::read_dir(proc.join("fs/nfsd/clients"));
    for client in clients.into_iter().flatten().flatten() {
        let text = |name| std::fs::read_to_string(client.path().join(name)).unwrap_or_default();
        let info = text("info");
        let address = info.lines().find_map(|l| l.strip_prefix("address: "));
        let address = address.unwrap_or_default().trim_matches('"');
        let host = address.rsplit_once(':').map_or(address, |(host, _)| host);
        let host = host.trim_matches(['[', ']']);
        for line in text("states").lines().filter(|l| l.contains("type: open")) {
            let name = line
                .split_once("filename: \"")
                .and_then(|(_, r)| r.rsplit_once('"'));
            if let Some((name, _)) = name {
                found.push((name.trim_start_matches('/').into(), host.to_owned()));
            }
        }
    }
    found
}

/// What a path under the mount root is.
struct Place {
    share: Option<String>,
    /// In the share, or the whole path.
    name: String,
    /// `disk 1`, `cache`; `None` for a share's own mount.
    place: Option<String>,
}

/// Sorts out `path`: `shares` are those that are mounted.
fn place_of(root: &Path, shares: &[String], path: &Path) -> Place {
    let whole = |place| Place {
        share: None,
        name: path.display().to_string(),
        place,
    };
    let mut parts = path.strip_prefix(root).unwrap_or(path).iter();
    let first = parts.next().unwrap_or_default().to_string_lossy();
    let number = first
        .strip_prefix("disk")
        .and_then(|n| n.parse::<u32>().ok());
    let place = match number {
        Some(n) => Some(format!("disk {n}")),
        None if first == crate::cache::CACHE_DIR => Some(first.into_owned()),
        None if first == crate::shares::USER_DIR => None,
        None => return whole(None),
    };
    let share = parts.next().map(|s| s.to_string_lossy().into_owned());
    match share.filter(|s| shares.contains(s)) {
        Some(share) => Place {
            share: Some(share),
            name: parts.as_path().display().to_string(),
            place,
        },
        None => whole(place),
    }
}

/// One process's open file or folder.
struct Open {
    /// For the system.
    path: PathBuf,
    folder: bool,
    writing: bool,
    deleted: bool,
    bytes: Option<u64>,
}

/// Reads a `/proc/<pid>` directory's open files on `host`'s mounts.
fn opens_of(
    dir: &Path,
    host: &[Mount],
    seen: &mut HashMap<PathBuf, HashMap<u64, Mount>>,
    root: &Path,
) -> Vec<Open> {
    // Programs share their view of the mounts, nearly all of them.
    let view = std::fs::read_link(dir.join("ns/mnt")).unwrap_or_else(|_| dir.to_owned());
    let mounts = seen.entry(view).or_insert_with(|| {
        mounts_in(&std::fs::read_to_string(dir.join("mountinfo")).unwrap_or_default())
    });
    if !mounts.values().any(|m| host.iter().any(|h| h.dev == m.dev)) {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut look = |link: PathBuf, info: Option<String>| {
        let Ok(target) = std::fs::read_link(&link) else {
            return;
        };
        if !target.is_absolute() && !target.has_root() {
            return; // A pipe, a socket.
        }
        let text = target.to_string_lossy();
        let kept = text.strip_suffix(" (deleted)");
        let deleted = kept.is_some();
        let target = kept.map_or(target.clone(), PathBuf::from);
        let field = |name: &str| {
            let of = info.as_ref()?.lines().find_map(|l| l.strip_prefix(name));
            of.map(str::trim)
        };
        let id = field("mnt_id:").and_then(|v| v.parse::<u64>().ok());
        let mount = match id.and_then(|id| mounts.get(&id)) {
            Some(mount) => Some(mount),
            None => mounts
                .values()
                .filter(|m| target.starts_with(&m.point))
                .max_by_key(|m| m.point.components().count()),
        };
        let Some(path) = mount.and_then(|m| for_the_system(host, m, &target)) else {
            return;
        };
        let flags = field("flags:").and_then(|v| u32::from_str_radix(v, 8).ok());
        // Not on a remote share: the other computer may not answer.
        let near = !path.starts_with(root.join(crate::remotes::REMOTES_DIR));
        let meta = near.then(|| std::fs::metadata(&link).ok()).flatten();
        // Without flags it is the folder a program is in, or the program.
        let folder = match &meta {
            Some(meta) => meta.is_dir(),
            None => flags.is_none_or(|f| f & O_DIRECTORY != 0),
        };
        found.push(Open {
            path,
            folder,
            writing: !folder && flags.is_some_and(|f| f & 3 != 0),
            deleted,
            bytes: meta.filter(|m| m.is_file()).map(|m| m.len()),
        });
    };
    let numbers = std::fs::read_dir(dir.join("fd")).into_iter().flatten();
    for fd in numbers.flatten() {
        let info = std::fs::read_to_string(dir.join("fdinfo").join(fd.file_name()));
        look(fd.path(), info.ok());
    }
    for link in ["cwd", "root", "exe"] {
        look(dir.join(link), None);
    }
    found
}

/// Who a process is; `None` for a share's mergerfs.
fn user_of(proc: &Path, pid: u32, names: &Names) -> Option<User> {
    let dir = proc.join(pid.to_string());
    let text = |name| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let comm = text("comm").trim().to_owned();
    let new = |kind, name: String, from| User {
        kind,
        name,
        from,
        pids: vec![pid],
    };
    if comm == "mergerfs" {
        return None;
    }
    if let Some(id) = container_of(&text("cgroup")) {
        let name = names.containers.get(id).cloned();
        let name = name.unwrap_or_else(|| id[..12].to_owned());
        return Some(new(Kind::Container, name, None));
    }
    if comm.starts_with("smbd") {
        let (name, from) = names.smb.get(&pid).cloned().unwrap_or_default();
        return Some(new(Kind::Smb, name, from));
    }
    if comm.starts_with("qemu-system") {
        let name = machine_of(&std::fs::read(dir.join("cmdline")).unwrap_or_default());
        return Some(new(Kind::Machine, name.unwrap_or(comm), None));
    }
    if comm.starts_with("paritas") {
        return Some(new(Kind::Paritas, String::new(), None));
    }
    let status = text("status");
    let uid = status.lines().find_map(|l| l.strip_prefix("Uid:"));
    let uid = uid.and_then(|l| l.split_whitespace().next()).unwrap_or("0");
    let from = (uid != "0").then(|| {
        let users = std::fs::read_to_string(proc.join("1/root/etc/passwd")).unwrap_or_default();
        let name = users.lines().find_map(|l| {
            let mut f = l.split(':');
            let name = f.next()?;
            (f.nth(1)? == uid).then(|| name.to_owned())
        });
        name.unwrap_or_else(|| format!("user {uid}"))
    });
    Some(new(Kind::Program, comm, from))
}

/// The mounts under `root` that the system has.
fn host_mounts(proc: &Path, root: &Path) -> Vec<Mount> {
    let info = std::fs::read_to_string(proc.join("1/mountinfo")).unwrap_or_default();
    let mut host: Vec<Mount> = mounts_in(&info)
        .into_values()
        .filter(|m| m.point.starts_with(root) && m.point != root)
        .collect();
    host.sort_by(|a, b| a.point.cmp(&b.point));
    host
}

/// Reads what is open under `root`, from the `/proc` at `proc`; only on and
/// below `within`, if given.
fn read_from(proc: &Path, root: &Path, within: Option<&Path>, names: &Names) -> OpenFiles {
    let host = host_mounts(proc, root);
    let user_dir = root.join(crate::shares::USER_DIR);
    let shares: Vec<String> = host
        .iter()
        .filter_map(|m| m.point.strip_prefix(&user_dir).ok()?.iter().next())
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let mut pids: Vec<u32> = std::fs::read_dir(proc)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    pids.sort_unstable();
    let mut seen = HashMap::new();
    let mut files: BTreeMap<PathBuf, OpenFile> = BTreeMap::new();
    for pid in pids {
        let mut opens = opens_of(&proc.join(pid.to_string()), &host, &mut seen, root);
        opens.retain(|o| within.is_none_or(|w| o.path.starts_with(w)));
        if opens.is_empty() {
            continue;
        }
        let user = user_of(proc, pid, names);
        for open in opens {
            let at = place_of(root, &shares, &open.path);
            // mergerfs is in its disks' folders all the time.
            if user.is_none() && open.folder {
                continue;
            }
            let path = match &at.share {
                Some(share) => join(&user_dir.join(share), Path::new(&at.name)),
                None => open.path.clone(),
            };
            let file = files.entry(path.clone()).or_insert_with(|| OpenFile {
                path,
                share: at.share,
                name: at.name,
                folder: open.folder,
                ..OpenFile::default()
            });
            file.bytes = file.bytes.max(open.bytes);
            file.deleted |= open.deleted;
            file.writing |= open.writing;
            if let Some(place) = at.place.filter(|p| !file.places.contains(p)) {
                file.places.push(place);
            }
            let Some(user) = &user else {
                continue;
            };
            let same =
                |u: &&mut User| u.kind == user.kind && u.name == user.name && u.from == user.from;
            match file.users.iter_mut().find(same) {
                Some(known) if known.pids.contains(&pid) => {}
                Some(known) => known.pids.push(pid),
                None => file.users.push(user.clone()),
            }
        }
    }
    let nfs = match files.values().any(|f| f.users.is_empty()) {
        true => nfs_opens(proc),
        false => Vec::new(),
    };
    for file in files.values_mut().filter(|f| f.users.is_empty()) {
        let clients = nfs.iter().filter(|(end, _)| file.path.ends_with(end));
        let mut from: Vec<Option<String>> = clients.map(|(_, c)| Some(c.clone())).collect();
        from.sort();
        from.dedup();
        if from.is_empty() {
            from.push(None);
        }
        file.users.extend(from.into_iter().map(|from| User {
            kind: Kind::Nfs,
            name: String::new(),
            from,
            pids: Vec::new(),
        }));
    }
    let left_out = files.len().saturating_sub(MOST);
    OpenFiles {
        files: files.into_values().take(MOST).collect(),
        left_out,
    }
}

/// What a program says within a few seconds; nothing if it does not.
fn said(program: &str, args: &[&str]) -> String {
    let mut command = std::process::Command::new("timeout");
    command.arg("5").arg(program).args(args);
    command.stdin(std::process::Stdio::null());
    match command.output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        _ => String::new(),
    }
}

/// The files in use under the mount root `root`.
pub fn read(root: &Path) -> OpenFiles {
    let names = Names {
        smb: smb_sessions(&said("smbstatus", &["--json", "--processes"])),
        containers: container_names(&said(
            "docker",
            &["ps", "--no-trunc", "--format", "{{.ID}} {{.Names}}"],
        )),
    };
    read_from(Path::new("/proc"), root, None, &names)
}

/// What is open on the filesystem mounted on `point`, for the end of a
/// message that says that it cannot be unmounted: `. Open there: a.mkv, b.txt
/// and 3 more`; empty if no file is.
pub fn open_there(point: &Path) -> String {
    // The mount root is not known here: it is above the disk, or above `user`.
    let above = point.parent().unwrap_or(point);
    let root = match above.file_name() {
        Some(name) if name == crate::shares::USER_DIR => above.parent().unwrap_or(above),
        _ => above,
    };
    let open = read_from(Path::new("/proc"), root, Some(point), &Names::default());
    said_of(&open)
}

fn said_of(open: &OpenFiles) -> String {
    let files: Vec<String> = open
        .files
        .iter()
        .filter(|f| !f.folder)
        .map(|f| match &f.share {
            Some(share) => format!("{share}/{}", f.name),
            None => f.name.clone(),
        })
        .collect();
    let more = files.len().saturating_sub(3) + open.left_out;
    match (files.is_empty(), more) {
        (true, _) => String::new(),
        (_, 0) => format!(". Open there: {}", files.join(", ")),
        _ => format!(". Open there: {} and {more} more", files[..3].join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "\
20 1 8:1 / / rw - ext4 /dev/root rw
40 20 259:1 / /mnt/disk1 rw - xfs /dev/ublkb0 rw
41 20 0:52 / /mnt/user/My\\040Films rw - fuse.mergerfs share:My\\040Films rw
42 20 8:33 / /mnt/cache rw - xfs /dev/sdc1 rw
";

    #[test]
    fn a_container_sees_a_share_elsewhere() {
        let host: Vec<Mount> = mounts_in(HOST).into_values().collect();
        // The folder `kids` of the share, as /data.
        let inside = mounts_in("90 80 0:52 /kids /data rw - fuse.mergerfs share:x rw\n");
        let m = &inside[&90];
        let found = for_the_system(&host, m, Path::new("/data/a.mkv"));
        assert_eq!(found, Some("/mnt/user/My Films/kids/a.mkv".into()));
        let found = for_the_system(&host, m, Path::new("/data"));
        assert_eq!(found, Some("/mnt/user/My Films/kids".into()));
        // Its own files are on none of ours.
        let own = mounts_in("91 80 0:99 / / rw - overlay overlay rw\n");
        assert_eq!(for_the_system(&host, &own[&91], Path::new("/etc/x")), None);
    }

    #[test]
    fn where_a_path_is() {
        let shares = ["films".to_string()];
        let of = |p: &str| {
            let at = place_of(Path::new("/mnt"), &shares, Path::new(p));
            (at.share, at.name.replace('\\', "/"), at.place)
        };
        let films = Some("films".to_string());
        assert_eq!(
            of("/mnt/user/films/a/b"),
            (films.clone(), "a/b".into(), None)
        );
        assert_eq!(
            of("/mnt/disk12/films/a/b"),
            (films, "a/b".into(), Some("disk 12".into()))
        );
        assert_eq!(
            of("/mnt/cache/docker/x"),
            (None, "/mnt/cache/docker/x".into(), Some("cache".into()))
        );
        assert_eq!(of("/mnt/remotes/nas/x").2, None);
    }

    #[test]
    fn who_it_is() {
        let id = "ab".repeat(32);
        assert_eq!(
            container_of(&format!("0::/system.slice/docker-{id}.scope\n")),
            Some(id.as_str())
        );
        assert_eq!(
            container_of(&format!("0::/docker/{id}\n")),
            Some(id.as_str())
        );
        assert_eq!(container_of("0::/system.slice/smbd.service\n"), None);
        let line = b"qemu-system-x86_64\0-name\0guest=win11,debug-threads=on\0-m\x004096\0";
        assert_eq!(machine_of(line).as_deref(), Some("win11"));
        let json = r#"{"sessions": {
            "1": {"server_id": {"pid": "77"}, "username": "anna", "remote_machine": "10.0.0.5"},
            "2": {"server_id": {"pid": "77"}, "username": "bert", "remote_machine": "10.0.0.5"},
            "3": {"server_id": {"pid": "77"}, "username": "anna", "remote_machine": "10.0.0.5"}}}"#;
        assert_eq!(
            smb_sessions(json)[&77],
            ("anna, bert".into(), Some("10.0.0.5".into()))
        );
        assert!(smb_sessions("").is_empty());
        assert!(smb_sessions("{\"sessions\": []}").is_empty());
    }

    /// A `/proc` of three programs: a Samba, the share's mergerfs, and an
    /// editor on the cache; and a file that only mergerfs has.
    #[cfg(unix)]
    #[test]
    fn whoever_has_it_and_where_it_is_are_put_together() {
        use std::os::unix::fs::symlink;
        let proc = std::env::temp_dir().join(format!("paritas-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&proc);
        let process = |pid: u32, comm: &str, open: &[(&str, u64, &str)]| {
            let dir = proc.join(pid.to_string());
            std::fs::create_dir_all(dir.join("fd")).unwrap();
            std::fs::create_dir_all(dir.join("fdinfo")).unwrap();
            std::fs::create_dir_all(dir.join("ns")).unwrap();
            symlink("mnt:[1]", dir.join("ns/mnt")).unwrap();
            std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
            std::fs::write(dir.join("mountinfo"), HOST).unwrap();
            for (n, (target, mount, flags)) in open.iter().enumerate() {
                symlink(target, dir.join("fd").join(n.to_string())).unwrap();
                let info = format!("pos:\t0\nflags:\t{flags}\nmnt_id:\t{mount}\n");
                std::fs::write(dir.join("fdinfo").join(n.to_string()), info).unwrap();
            }
        };
        process(1, "systemd", &[("/dev/null", 20, "0100002")]);
        process(
            50,
            "mergerfs",
            &[
                ("/mnt/disk1/My Films/a.mkv", 40, "0100000"),
                ("/mnt/disk1/My Films/n.mkv", 40, "0100000"),
                ("/mnt/disk1", 40, "0200000"),
            ],
        );
        process(
            60,
            "smbd[10.0.0.5]",
            &[
                ("/mnt/user/My Films/a.mkv", 41, "0100002"),
                ("/mnt/user/My Films", 41, "0200000"),
                ("socket:[123]", 9, "02"),
            ],
        );
        process(
            70,
            "vim",
            &[("/mnt/cache/docker/x.log (deleted)", 42, "0100001")],
        );
        let client = proc.join("fs/nfsd/clients/3");
        std::fs::create_dir_all(&client).unwrap();
        std::fs::write(
            client.join("info"),
            "clientid: 0x1\naddress: \"10.0.0.9:801\"\n",
        )
        .unwrap();
        std::fs::write(
            client.join("states"),
            "- 0x1: { type: open, access: r-, superblock: \"00:34:7\", filename: \"My Films/n.mkv\" }\n",
        )
        .unwrap();
        let names = Names {
            smb: [(60, ("anna".to_string(), Some("10.0.0.5".to_string())))].into(),
            ..Names::default()
        };
        let open = read_from(&proc, Path::new("/mnt"), None, &names);
        let all: Vec<_> = open
            .files
            .iter()
            .map(|f| {
                let who: Vec<String> = f.users.iter().map(User::words).collect();
                let path = f.path.display().to_string();
                (
                    path,
                    f.places.join(","),
                    f.writing,
                    f.folder,
                    who.join("; "),
                )
            })
            .collect();
        let line = |p: &str, at: &str, w, f, who: &str| {
            (p.to_string(), at.to_string(), w, f, who.to_string())
        };
        assert_eq!(
            all,
            [
                line("/mnt/cache/docker/x.log", "cache", true, false, "vim"),
                line(
                    "/mnt/user/My Films",
                    "",
                    false,
                    true,
                    "anna over SMB from 10.0.0.5"
                ),
                line(
                    "/mnt/user/My Films/a.mkv",
                    "disk 1",
                    true,
                    false,
                    "anna over SMB from 10.0.0.5"
                ),
                line(
                    "/mnt/user/My Films/n.mkv",
                    "disk 1",
                    false,
                    false,
                    "NFS from 10.0.0.9"
                ),
            ]
        );
        assert!(open.files[0].deleted);
        // What is in the way on one disk.
        let disk = Path::new("/mnt/disk1");
        let there = read_from(&proc, Path::new("/mnt"), Some(disk), &names);
        assert_eq!(
            said_of(&there),
            ". Open there: My Films/a.mkv, My Films/n.mkv"
        );
        std::fs::remove_dir_all(&proc).unwrap();
    }
}
