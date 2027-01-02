//! The demo's pools: one on two SSDs, and those made of the demo's unassigned
//! disks. What is done to one takes some seconds.

use paritasd::control::{DiskContents, DiskInfo};
use paritasd::health::{DiskHealth, HealthState};
use paritasd::pools::{Checked, DiskStatus, Pool, PoolAct, PoolDisk, PoolStatus, usable};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RUN: Duration = Duration::from_secs(6);
const HALF_TB: u64 = 500_000_000_000;

/// What is done to a pool.
struct Work {
    since: Instant,
    words: String,
    /// What it has come to then.
    pool: Pool,
    disks: Vec<PathBuf>,
}

struct One {
    pool: Pool,
    /// Its disks, in the order of the pool's.
    disks: Vec<PathBuf>,
    used: u64,
    work: Option<Work>,
}

/// The demo's pools.
pub struct DemoPools(Mutex<Vec<One>>);

impl std::fmt::Debug for DemoPools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoPools")
    }
}

fn disk_of(name: &str, number: u32, bytes: u64) -> PoolDisk {
    PoolDisk {
        id: format!("{name}-{number}"),
        number,
        bytes,
        part: None,
    }
}

fn pool(name: &str, copies: u8, sizes: &[u64]) -> Pool {
    Pool {
        uuid: format!("demo-{}", name.to_lowercase().replace(' ', "-")),
        name: name.into(),
        copies,
        disks: (1..)
            .zip(sizes)
            .map(|(n, bytes)| disk_of(name, n, *bytes))
            .collect(),
        check_every: paritasd::pools::CHECK_EVERY,
        since: paritasd::check::now(),
        ..Pool::default()
    }
}

impl Default for DemoPools {
    fn default() -> DemoPools {
        let mut fast = pool("Fast", 2, &[HALF_TB, HALF_TB]);
        fast.checked = Some(Checked {
            at: paritasd::check::now() - 9 * 86_400,
            corrected: 0,
            lost: 0,
        });
        DemoPools(Mutex::new(vec![One {
            pool: fast,
            disks: vec!["/dev/nvme2n1".into(), "/dev/nvme3n1".into()],
            used: 121_000_000_000,
            work: None,
        }]))
    }
}

impl One {
    /// Ends the work whose time is up.
    fn advance(&mut self) {
        if let Some(w) = self.work.take_if(|w| w.since.elapsed() >= RUN) {
            (self.pool, self.disks) = (w.pool, w.disks);
        }
    }

    fn begin(&mut self, words: String, pool: Pool, disks: Vec<PathBuf>) {
        self.work = Some(Work {
            since: Instant::now(),
            words,
            pool,
            disks,
        });
    }

    fn status(&self) -> PoolStatus {
        let sizes: Vec<u64> = self.pool.disks.iter().map(|d| d.bytes).collect();
        let bytes = usable(&sizes, self.pool.copies);
        let disk = |(d, path): (&PoolDisk, &PathBuf)| DiskStatus {
            number: d.number,
            disk: Some(path.clone()),
            bytes: d.bytes,
            whole: true,
            errors: 0,
            health: Some(DiskHealth {
                state: HealthState::Ok,
                serial: Some(format!("DEMOPOOL{}", d.number)),
                checked_at: paritasd::check::now(),
                ..DiskHealth::default()
            }),
        };
        PoolStatus {
            pool: self.pool.clone(),
            disks: self.pool.disks.iter().zip(&self.disks).map(disk).collect(),
            mount_point: Some(format!("/mnt/pools/{}", self.pool.name).into()),
            space: Some(paritasd::fs::Space {
                bytes,
                used: self.used,
                free: bytes.saturating_sub(self.used),
            }),
            may_fail: self.pool.spare(),
            working: self.work.as_ref().map(|w| {
                let far = w.since.elapsed().as_secs_f64() / RUN.as_secs_f64() * 100.0;
                format!("{}: {:.0}%", w.words, far.min(99.0))
            }),
            ..PoolStatus::default()
        }
    }
}

/// The size of the disk at `path`, if a pool may take it.
fn take(spares: &[DiskInfo], path: &Path, erase: bool) -> Result<u64, String> {
    let found = spares.iter().find(|d| d.path == path);
    let found = found.ok_or_else(|| format!("{} is not an unassigned disk", path.display()))?;
    match &found.contents {
        DiskContents::InUse { why } | DiskContents::Unreadable { why } => {
            Err(format!("{}: {why}", path.display()))
        }
        DiskContents::Blank => Ok(found.bytes),
        _ if erase => Ok(found.bytes),
        _ => Err(format!(
            "{} is not blank: choose to erase it, or pick another disk",
            path.display()
        )),
    }
}

fn in_pool(shares: &[(String, String)], uuid: &str) -> Vec<String> {
    let its = shares.iter().filter(|(pool, _)| pool == uuid);
    its.map(|(_, name)| name.clone()).collect()
}

impl DemoPools {
    /// The disks that the pools have, or are getting.
    pub fn disks(&self) -> Vec<PathBuf> {
        let all = self.0.lock().unwrap();
        let of = |o: &One| {
            let coming = o.work.as_ref().map_or(&[][..], |w| &w.disks);
            [&o.disks, coming].concat()
        };
        all.iter().flat_map(of).collect()
    }

    /// What the pool with this UUID is called.
    pub fn name_of(&self, uuid: &str) -> Option<String> {
        let all = self.0.lock().unwrap();
        let its = all.iter().find(|o| o.pool.uuid == uuid);
        its.map(|o| o.pool.name.clone())
    }

    /// The pools. `shares` are those in pools, each with its pool's UUID.
    pub fn list(&self, shares: &[(String, String)]) -> Vec<PoolStatus> {
        let mut all = self.0.lock().unwrap();
        all.iter_mut()
            .map(|o| {
                o.advance();
                PoolStatus {
                    shares: in_pool(shares, &o.pool.uuid),
                    ..o.status()
                }
            })
            .collect()
    }

    fn free(all: &[One], name: &str) -> Result<(), String> {
        paritasd::pools::check_name(name)?;
        let has = |o: &One| o.pool.name.eq_ignore_ascii_case(name);
        match all.iter().any(has) {
            true => Err(format!("there is a pool called {name} already")),
            false => Ok(()),
        }
    }

    /// Does it. `spares` are the disks that it may take, and `shares` those in
    /// pools, each with its pool's UUID.
    pub fn act(
        &self,
        name: &str,
        act: &PoolAct,
        spares: &[DiskInfo],
        shares: &[(String, String)],
    ) -> Result<String, String> {
        let mut all = self.0.lock().unwrap();
        all.iter_mut().for_each(One::advance);
        if let PoolAct::Create {
            disks,
            copies,
            erase,
            encrypt,
        } = act
        {
            DemoPools::free(&all, name)?;
            if disks.len() < usize::from(*copies) {
                return Err(format!(
                    "everything on {copies} disks needs at least {copies} disks"
                ));
            }
            let sizes = disks.iter().map(|d| take(spares, d, *erase));
            let sizes = sizes.collect::<Result<Vec<_>, _>>()?;
            all.push(One {
                pool: Pool {
                    encrypted: *encrypt,
                    ..pool(name, *copies, &sizes)
                },
                disks: disks.clone(),
                used: 0,
                work: None,
            });
            return Ok(format!(
                "the pool {name} was made: shares can be put there, on the Shares page"
            ));
        }
        if let PoolAct::Rename { to } = act {
            DemoPools::free(&all, to)?;
        }
        let at = all
            .iter()
            .position(|o| o.pool.name == name || o.pool.uuid == name);
        let at = at.ok_or_else(|| format!("there is no pool {name}"))?;
        if let PoolAct::Delete { confirm } = act {
            let its = in_pool(shares, &all[at].pool.uuid);
            if *confirm != all[at].pool.name {
                return Err("give its name to delete it".into());
            }
            if !its.is_empty() {
                return Err(format!(
                    "shares are in it: {}. Move them to an array, or delete them, first",
                    its.join(", ")
                ));
            }
            let gone = all.remove(at).pool.name;
            return Ok(format!(
                "the pool {gone} is deleted, and its disks are blank"
            ));
        }
        one_act(&mut all[at], act, spares)
    }
}

/// What is done to a pool that is there, and stays.
fn one_act(one: &mut One, act: &PoolAct, spares: &[DiskInfo]) -> Result<String, String> {
    let name = one.pool.name.clone();
    if matches!(act, PoolAct::Stop) {
        return match one.work.take() {
            Some(_) => Ok(format!("what is being done to the pool {name} ends")),
            None => Err("nothing is being done to it".into()),
        };
    }
    if one.work.is_some() {
        return Err(format!(
            "the pool {name} is being worked on: wait until that is done, or stop it"
        ));
    }
    let (mut new, mut disks) = (one.pool.clone(), one.disks.clone());
    let place = |number: u32| {
        let at = one.pool.disks.iter().position(|d| d.number == number);
        at.ok_or_else(|| format!("it has no disk {number}"))
    };
    match act {
        PoolAct::Rename { to } => {
            one.pool.name.clone_from(to);
            Ok(format!("the pool {name} is called {to} now"))
        }
        PoolAct::CheckEvery { days } => {
            one.pool.check_every = *days;
            Ok(match days {
                0 => "it is checked only when asked".into(),
                n => format!("it is checked every {n} days"),
            })
        }
        PoolAct::Check => {
            new.checked = Some(Checked {
                at: paritasd::check::now(),
                ..Checked::default()
            });
            one.begin("checking everything in it".into(), new, disks);
            Ok(format!(
                "the pool {name} is being checked, and can be used meanwhile"
            ))
        }
        PoolAct::Add { disk, erase } => {
            let bytes = take(spares, disk, *erase)?;
            let number = new.disks.iter().map(|d| d.number).max().unwrap_or(0) + 1;
            new.disks.push(disk_of(&name, number, bytes));
            disks.push(disk.clone());
            // It is its disk at once; the files follow.
            (one.pool, one.disks) = (new.clone(), disks.clone());
            one.begin("spreading the files over its disks".into(), new, disks);
            Ok(format!("{} is a disk of the pool {name}", disk.display()))
        }
        PoolAct::Replace {
            number,
            disk,
            erase,
        } => {
            let at = place(*number)?;
            let bytes = take(spares, disk, *erase)?;
            if bytes < new.disks[at].bytes {
                return Err(format!("{} is too small", disk.display()));
            }
            new.disks[at].bytes = bytes;
            disks[at].clone_from(disk);
            one.begin(format!("copying to {}", disk.display()), new, disks);
            Ok(format!(
                "{} is being filled, in the place of disk {number}",
                disk.display()
            ))
        }
        PoolAct::TakeOut { number } => {
            let at = place(*number)?;
            if new.disks.len() <= usize::from(new.copies) {
                return Err(format!(
                    "it keeps everything on {} disks, and would have fewer: put another in its \
                     place instead",
                    new.copies
                ));
            }
            new.disks.remove(at);
            disks.remove(at);
            let what = format!("putting what is on disk {number} on the others");
            one.begin(what, new, disks);
            Ok(format!(
                "what is on disk {number} is being put on the others"
            ))
        }
        _ => Err("this demo does not do that".into()),
    }
}
