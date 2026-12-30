//! Going on with the devices of a server that died.
//!
//! A server that is killed, or crashes, leaves its devices behind: the kernel
//! keeps them, and what is asked of them waits (`UBLK_F_USER_RECOVERY`). The
//! next server takes them over, so the filesystems and shares on them stay
//! mounted and only pause. What the dead server was asked and had not
//! answered is asked again (`UBLK_F_USER_RECOVERY_REISSUE`), which does no
//! harm: a write done twice is the same write.
//!
//! All are taken over, or none: only those of the same array, with every slot
//! as it was. If that cannot be, they are removed at once, for whatever waits
//! on them would wait for ever; it fails instead, and the mounts are taken off
//! as those of any device that is gone.

use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// What the devices made here keep doing when this server dies.
pub(super) const FLAGS: u64 =
    (libublk::sys::UBLK_F_USER_RECOVERY | libublk::sys::UBLK_F_USER_RECOVERY_REISSUE) as u64;

/// What is served, for the next server: in memory, as devices do not outlive
/// the system.
const RECORD: &str = "/run/paritas/devices.json";

/// How long a server that just died may take to be gone from its devices.
const DYING: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Served {
    array: String,
    block_size: u32,
    /// The size of each slot's device, in bytes.
    slots: BTreeMap<usize, u64>,
}

impl Served {
    fn of(array: &Array, slots: &[SlotInfo]) -> Served {
        Served {
            array: array.superblock().array_uuid.to_string(),
            block_size: array.logical_block_size(),
            slots: slots.iter().map(|s| (s.slot, s.bytes)).collect(),
        }
    }
}

/// An array with its slots that have devices.
pub(super) type Slots<'a> = (&'a Array, &'a [SlotInfo]);

/// What is served, by the arrays' UUIDs.
#[derive(Debug, PartialEq, Eq)]
struct Record(Vec<Served>);

impl Record {
    fn of(arrays: &[Slots<'_>]) -> Record {
        let mut all: Vec<Served> = arrays.iter().map(|(a, s)| Served::of(a, s)).collect();
        all.sort_by(|a, b| a.array.cmp(&b.array));
        Record(all)
    }

    /// One array as it always was, for a version that knows of one; several
    /// as a list.
    fn text(&self) -> Vec<u8> {
        match &self.0[..] {
            [one] => serde_json::to_vec(one),
            all => serde_json::to_vec(all),
        }
        .expect("serialises")
    }

    fn read(path: &Path) -> Option<Record> {
        let one = crate::record::load::<Served>(path).map(|one| vec![one]);
        one.or_else(|| crate::record::load(path)).map(Record)
    }

    fn slots(&self) -> BTreeSet<usize> {
        let slots = self.0.iter().flat_map(|a| a.slots.keys());
        slots.copied().collect()
    }
}

/// Notes what is served now.
pub(super) fn note(arrays: &[Slots<'_>]) {
    let text = Record::of(arrays).text();
    if let Err(e) = crate::record::save(Path::new(RECORD), &text) {
        eprintln!("paritasd: {RECORD}: {e}");
    }
}

/// Nothing is served any more: the devices were removed.
pub(super) fn forget() {
    let _ = std::fs::remove_file(RECORD);
}

/// This server's unit, whose programs are its own.
const UNIT: &str = "/paritas.service";

/// Ends the programs an earlier server started and left in its unit, such as a
/// `blkid` that was reading one of its devices. systemd does not wait for them
/// (`KillMode=process`): such a read goes on once the device has a server
/// again, so to wait for its end first is to wait for ever.
pub(super) fn end_helpers() {
    let own = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let Some(group) = unit_group(&own) else {
        return;
    };
    let procs = format!("/sys/fs/cgroup{group}/cgroup.procs");
    let ended = end_others(Path::new(&procs));
    if ended > 0 {
        eprintln!("paritasd: ended {ended} program(s) of the server before this one");
    }
}

/// The group of processes in what `/proc/self/cgroup` says, if it is the
/// server's unit: elsewhere, in someone's shell, the others are not its own.
fn unit_group(own: &str) -> Option<&str> {
    own.lines()
        .find_map(|l| l.strip_prefix("0::"))
        .filter(|g| g.ends_with(UNIT))
}

/// Ends every process listed in the file `procs` but this one, and says how
/// many. They need not be gone when this returns.
fn end_others(procs: &Path) -> usize {
    let mut ended = BTreeSet::new();
    // Again, for one that was being started by another.
    for _ in 0..3 {
        let list = std::fs::read_to_string(procs).unwrap_or_default();
        for pid in list.lines().filter_map(|l| l.trim().parse::<i32>().ok()) {
            if pid > 1 && pid != std::process::id() as i32 {
                // SAFETY: only sends a signal.
                unsafe { libc::kill(pid, libc::SIGKILL) };
                ended.insert(pid);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    ended.len()
}

/// Whether a process is there and has not ended.
fn runs(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
        // `PID (NAME) STATE …`; a zombie has ended.
        let state = s.rsplit(") ").next().and_then(|r| r.chars().next());
        !matches!(state, Some('Z' | 'X') | None)
    })
}

/// The devices that wait for a server, of the slots in the record.
fn waiting() -> BTreeSet<usize> {
    let Some(served) = Record::read(Path::new(RECORD)) else {
        return BTreeSet::new();
    };
    let asked = Instant::now();
    let there = |slot: &usize| Path::new(&format!("/sys/class/ublk-char/ublkc{slot}")).exists();
    served
        .slots()
        .into_iter()
        .filter(there)
        .filter(|&slot| {
            loop {
                let Ok(ctrl) = UblkCtrl::new_simple(slot as i32) else {
                    return false;
                };
                let info = ctrl.dev_info();
                if info.flags & FLAGS != FLAGS {
                    return false;
                }
                if u32::from(info.state) == libublk::sys::UBLK_S_DEV_QUIESCED {
                    return true;
                }
                // Still its own: another server's, or one that is ending.
                if runs(info.ublksrv_pid) || asked.elapsed() > DYING {
                    return false;
                }
                thread::sleep(Duration::from_millis(100));
            }
        })
        .collect()
}

/// Whether a server that died left devices that wait for the next: then the
/// array was in use a moment ago, and goes on at once. A disk that is gone
/// since is one that failed in use, not one to wait for as at boot.
pub fn left() -> bool {
    !waiting().is_empty()
}

/// The arrays that a server which died served, by UUID, if its devices wait
/// for the next.
pub(super) fn served_before() -> Option<BTreeSet<String>> {
    if waiting().is_empty() {
        return None;
    }
    let record = Record::read(Path::new(RECORD))?;
    Some(record.0.into_iter().map(|a| a.array).collect())
}

/// Takes over the devices left behind, if they are what `arrays` serve now,
/// with this many queues. Returns whether they were; if not, they
/// were removed.
pub(super) fn take(arrays: &[Slots<'_>], queues: u16) -> bool {
    let waiting = waiting();
    if waiting.is_empty() {
        return false;
    }
    let now = Record::of(arrays);
    let was = Record::read(Path::new(RECORD));
    let same = was.as_ref() == Some(&now) && waiting == now.slots();
    let taken = same
        && waiting.iter().all(|&slot| {
            UblkCtrl::new_simple(slot as i32).is_ok_and(|ctrl| {
                let info = ctrl.dev_info();
                info.nr_hw_queues == queues
                    && info.queue_depth == QUEUE_DEPTH
                    && info.max_io_buf_bytes == IO_BUF_BYTES
                    && ctrl.start_user_recover().is_ok_and(|r| r >= 0)
            })
        });
    if !taken {
        eprintln!(
            "paritasd: the devices of the server that died are not taken over: what is served \
             now is not the same"
        );
        remove(&waiting);
        if crate::system::managed() {
            end_guests();
        }
    }
    taken
}

/// Removes the devices left behind, if any: no server is going to take them
/// over soon. Returns whether there were some.
pub fn give_up() -> bool {
    let waiting = waiting();
    remove(&waiting);
    if !waiting.is_empty() && crate::system::managed() {
        end_guests();
    }
    !waiting.is_empty()
}

/// Ends the virtual machines, Docker and its containers: their files are gone,
/// and as long as one holds some open, the kernel keeps the dead device, whose
/// number the next server needs. That starts them again.
fn end_guests() {
    let ask = |args: &[&str]| {
        let args: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_ref()).collect();
        if let Err(e) = crate::fs::host_run("systemctl", &args) {
            eprintln!("paritasd: {e}");
        }
    };
    // Not waited for: at a shutdown the socket is stopped after every service,
    // so after this server's, which may be what waits here (ExecStopPost).
    ask(&["stop", "--no-block", "docker.socket"]);
    ask(&[
        "stop",
        "paritas-vm-*.service",
        "docker.service",
        // They outlive Docker, each in its own.
        "docker-*.scope",
    ]);
}

/// Where a device is noted that was removed and that something may still hold:
/// the system does not show it any more, but its number is taken.
fn leaving(slot: usize) -> PathBuf {
    PathBuf::from(format!("/run/paritas/ublk-{slot}.leaving"))
}

/// Whether the device of a server that ended is still there, also one that is
/// gone and that something still holds. A dead one is removed here, without
/// waiting for what holds it: the library must not be asked to make a new one
/// meanwhile, as it removes the one that is there, and waits for that for ever.
pub(super) fn occupied(slot: usize) -> bool {
    let shown = Path::new(&format!("/sys/class/ublk-char/ublkc{slot}")).exists();
    let note = leaving(slot);
    // The library says so in the log if it is asked about one that is not there.
    if !shown && !note.exists() {
        return false;
    }
    let Ok(ctrl) = UblkCtrl::new_simple(slot as i32) else {
        let _ = std::fs::remove_file(note);
        return false;
    };
    if shown && u32::from(ctrl.dev_info().state) == libublk::sys::UBLK_S_DEV_DEAD {
        let _ = std::fs::write(&note, "");
        if ctrl.del_dev_async().is_err() {
            // A kernel that cannot: left to the library.
            let _ = std::fs::remove_file(note);
            return false;
        }
    }
    true
}

fn remove(slots: &BTreeSet<usize>) {
    if slots.is_empty() {
        return;
    }
    // First: a share whose disks are gone would write into their empty mount
    // points, in memory.
    crate::fs::detach_shares();
    for &slot in slots {
        if let Ok(ctrl) = UblkCtrl::new_simple(slot as i32) {
            // What waits on it fails now.
            let _ = ctrl.kill_dev();
        }
    }
    detach_dead();
    for &slot in slots {
        if let Ok(ctrl) = UblkCtrl::new_simple(slot as i32) {
            // Its number is free once nothing holds it any more.
            let _ = std::fs::write(leaving(slot), "");
            let _ = ctrl.del_dev_async();
        }
    }
    forget();
}

/// Takes off the mounts of devices that are gone, saying so.
pub(super) fn detach_dead() {
    for point in crate::fs::detach_dead_mounts() {
        eprintln!(
            "{} was left mounted by a server that ended without stopping: taken off",
            point.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_of_one_array_and_of_several() {
        let served = |array: &str, first: usize| Served {
            array: array.into(),
            block_size: 4096,
            slots: BTreeMap::from([(first, 1 << 30), (first + 1, 2 << 30)]),
        };
        let path = std::env::temp_dir().join(format!("paritas-devices-{}", std::process::id()));
        for record in [
            Record(vec![served("a", 0)]),
            Record(vec![served("a", 0), served("b", 5)]),
        ] {
            crate::record::save(&path, &record.text()).unwrap();
            assert_eq!(Record::read(&path).as_ref(), Some(&record));
        }
        assert_eq!(
            Record::read(&path).unwrap().slots(),
            BTreeSet::from([0, 1, 5, 6])
        );
        // As a version for one array wrote it, and reads it.
        let one = serde_json::to_vec(&served("a", 0)).unwrap();
        assert_eq!(Record(vec![served("a", 0)]).text(), one);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_process_that_ended() {
        assert!(runs(std::process::id() as i32));
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id() as i32;
        // Ended, but not waited for: a zombie.
        thread::sleep(Duration::from_millis(300));
        assert!(!runs(pid));
        child.wait().unwrap();
        assert!(!runs(pid));
    }

    #[test]
    fn only_the_servers_own_unit_is_cleared() {
        let unit = "0::/system.slice/paritas.service\n";
        assert_eq!(unit_group(unit), Some("/system.slice/paritas.service"));
        for elsewhere in [
            "0::/user.slice/user-0.slice/session-3.scope\n",
            "0::/system.slice/paritas-web.service\n",
            "0::/\n",
            "",
        ] {
            assert_eq!(unit_group(elsewhere), None, "{elsewhere}");
        }
    }

    #[test]
    fn programs_that_were_left_are_ended() {
        let mut left = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = left.id() as i32;
        let procs = std::env::temp_dir().join(format!("paritas-left-{pid}"));
        // With this one among them, which goes on.
        std::fs::write(&procs, format!("{}\n{pid}\n", std::process::id())).unwrap();
        assert_eq!(end_others(&procs), 1);
        assert!(!left.wait().unwrap().success());
        std::fs::remove_file(&procs).unwrap();
        assert_eq!(end_others(&procs), 0);
    }
}
