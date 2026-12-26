//! Sending a copy: restic in its unit, with what it says turned into a job's
//! progress, and how it went kept.

use super::sending::{
    Copy, Kept, Past, READS, SHARE, Sending, Sent, TARGET, WRITES, backup, busy, copies_of_others,
    forget, list_what_is_there, name_of, plainer, prune, restore, unlock,
};
use super::{Said, said};
use crate::files::{FileJobs, JobState};
use crate::plans::{Ended, Local};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How many past runs are kept of each copy.
const RUNS: usize = 20;
/// restic's exit code for a copy that is there, but for some files that could
/// not be read.
const SOME_LEFT_OUT: i32 = 3;

/// How long it may try in vain before it is ended: restic would for a quarter
/// of an hour, and say little.
const IN_VAIN: Duration = Duration::from_secs(5 * 60);

/// How much a part of the first copy has: what is sent in some hours.
fn part_bytes(limit: Option<u32>) -> u64 {
    let most = 50 << 30;
    let sent = |kib: u32| u64::from(kib) * 1024 * 4 * 3600;
    limit.map_or(most, sent).clamp(1 << 30, most)
}

/// Whether a line of restic's says what trying again does not help against.
fn hopeless(line: &str) -> bool {
    [
        "(507)",
        "(413)",
        "(401)",
        "certificate signed by unknown",
        "certificate is not valid",
    ]
    .iter()
    .any(|sign| line.contains(sign))
}

/// How a run ended: how, what there is to say, and the bytes that were new.
pub type Outcome = (JobState, String, u64);

/// Paths with a colon between them, as systemd reads them in a setting: quotes
/// around each.
fn quoted(paths: &[&Path]) -> String {
    let one = |p: &&Path| {
        let mut out = String::from("\"");
        for c in p.display().to_string().chars() {
            if matches!(c, '\\' | '"' | ':') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    };
    let all: Vec<String> = paths.iter().map(one).collect();
    all.join(":")
}

/// What is told of a run: whether it is bad news, a subject and the text.
/// Only of the first failure of several, and of the end of them.
fn told(share: &str, server: &str, run: &Sent, before: &[Sent]) -> Option<(bool, String, String)> {
    let last = before
        .iter()
        .find(|r| matches!(r.result, Ended::Done | Ended::Failed));
    let failed_before = last.is_some_and(|r| r.result == Ended::Failed);
    let good = before.iter().find(|r| r.result == Ended::Done);
    match run.result {
        Ended::Failed => {
            // Again once a week has no copy: it is easily forgotten.
            let since = good.map_or(0, |r| run.started.saturating_sub(r.ended) / 86_400);
            let times = before
                .iter()
                .take_while(|r| r.result != Ended::Done)
                .filter(|r| r.result == Ended::Failed)
                .count();
            if failed_before && (times + 1) % 7 != 0 {
                return None;
            }
            let age = match (good, since) {
                (None, _) => " There is no copy of it there yet.".to_string(),
                (Some(_), 0 | 1) => String::new(),
                (Some(_), days) => format!(" The last copy is {days} days old."),
            };
            Some((
                true,
                format!("Share {share} was not sent to {server}"),
                format!("{}.{age} It is tried again at its next time.", run.message),
            ))
        }
        Ended::Done if failed_before => Some((
            false,
            format!("Share {share} is sent to {server} again"),
            run.message.clone(),
        )),
        _ => None,
    }
}

impl Sending {
    /// The copies whose time has come, and that are not being sent.
    pub fn due(&self, now: Local) -> Vec<Copy> {
        let (past, running) = (self.past.lock().unwrap(), self.running.lock().unwrap());
        self.kept()
            .copies
            .into_iter()
            .filter(|c| !c.paused)
            .filter(|c| {
                let name = name_of(&c.share, &c.to);
                !busy(&running, &c.to)
                    && past.get(&name).is_some_and(|k| {
                        k.again || crate::plans::due(&c.days, &c.at, k.day, now).is_some()
                    })
            })
            .collect()
    }

    /// The copy of `share` to a server, as it is kept.
    pub fn copy(&self, share: &str, to: &str) -> Result<Copy, String> {
        let copies = self.kept().copies.into_iter();
        copies
            .into_iter()
            .find(|c| c.share == share && c.to == to)
            .ok_or_else(|| format!("share {share} is not sent there"))
    }

    /// Notes that `copy` is being sent: `false` if it is already, or if another
    /// is to the same server. Two at once are in each other's way there.
    pub fn begin(&self, copy: &Copy) -> bool {
        let mut running = self.running.lock().unwrap();
        if busy(&running, &copy.to) {
            return false;
        }
        running.push(name_of(&copy.share, &copy.to));
        true
    }

    /// At the server's start: ends what an earlier one, which died, had begun.
    pub fn tidy(&self) {
        for unit in ["paritas-mirror-sending-*", "paritas-mirror-restoring-*"] {
            let _ = self.programs.run("systemctl", &["stop", unit]);
        }
    }

    /// Notes that what is sent of `name` from now on is in no list, until it
    /// came to its end: whatever ends it, a power cut too. Whether that was so
    /// before.
    fn unlisted_from_now(&self, name: &str) -> bool {
        let mut past = self.past.lock().unwrap();
        let known = past.entry(name.to_string()).or_default();
        let before = std::mem::replace(&mut known.unlisted, true);
        if !before {
            self.keep_past(&past);
        }
        before
    }

    /// Notes how it went, and says what to tell of it, if anything. `began` is
    /// when it did: one that goes on past midnight has not had the next day's
    /// turn.
    pub fn end(&self, copy: &Copy, run: Sent, began: Local) -> Option<(bool, String, String)> {
        let name = name_of(&copy.share, &copy.to);
        self.running.lock().unwrap().retain(|r| *r != name);
        let kept: Kept = self.kept();
        // Forgotten meanwhile.
        let known = |c: &Copy| c.share == copy.share && c.to == copy.to;
        if !kept.copies.iter().any(known) {
            return None;
        }
        let server = kept.servers.iter().find(|s| s.name == copy.to)?;
        let mut past = self.past.lock().unwrap();
        let known: &mut Past = past.entry(name).or_default();
        known.again = run.result == Ended::CutShort;
        known.unlisted = run.result != Ended::Done;
        if run.result == Ended::Done {
            (known.whole, known.upto) = (true, None);
        }
        if !known.again {
            known.day = crate::plans::turn(&copy.days, &copy.at, known.day, began);
        }
        let tell = told(&copy.share, &server.server, &run, &known.runs);
        known.runs.insert(0, run);
        known.runs.truncate(RUNS);
        self.keep_past(&past);
        tell
    }

    /// Sends `copy` from the folder `source`, and does not return before it
    /// ended. `cache` is a folder for what restic remembers of the other side.
    pub fn send(
        &self,
        copy: &Copy,
        source: &Path,
        cache: &Path,
        jobs: &FileJobs,
        id: u64,
        stop: &AtomicBool,
    ) -> Outcome {
        self.try_send(copy, source, cache, jobs, id, stop)
            .unwrap_or_else(|why| (JobState::Failed, why, 0))
    }

    fn try_send(
        &self,
        copy: &Copy,
        source: &Path,
        cache: &Path,
        jobs: &FileJobs,
        id: u64,
        stop: &AtomicBool,
    ) -> Result<Outcome, String> {
        let kept = self.kept();
        let server = kept.servers.iter().find(|s| s.name == copy.to);
        let server = server.ok_or("there is no such server")?;
        let key = kept.key.as_deref().ok_or("there is no key")?;
        if self.holds_copies(source) {
            return Err(copies_of_others(&copy.share));
        }
        let given = self.give(server, self.reach(server)?, key)?;
        self.programs.make_owned(cache, 0, 0)?;
        let unit = format!("paritas-mirror-sending-{id}.service");
        let share = Path::new(SHARE);
        let more = [
            format!("--unit={unit}"),
            format!(
                "--description=Paritas: Mirror Backup of share {}",
                copy.share
            ),
            format!("--property=BindReadOnlyPaths={}", quoted(&[source, share])),
            format!(
                "--property=BindPaths={}",
                quoted(&[cache, Path::new("/cache")])
            ),
            "--setenv=RESTIC_CACHE_DIR=/cache".into(),
            // Once in two seconds is often enough to be told how far it is.
            "--setenv=RESTIC_PROGRESS_FPS=0.5".into(),
            // At once, or not for minutes, where the other server is away.
            "--property=TimeoutStopSec=10".into(),
        ];
        if self.unlisted_from_now(&name_of(&copy.share, &copy.to)) {
            // To see whether the one that left a lock still runs, restic sends
            // a signal to whatever has its number now: not here.
            let mut alone = more.to_vec();
            alone.push("--property=SystemCallFilter=~kill pidfd_send_signal".into());
            alone.push("--property=SystemCallErrorNumber=EPERM".into());
            for what in [unlock(server), list_what_is_there(server)] {
                let args = [Sending::unit(&given, "", &alone), what];
                // It cannot remove the lists it replaces (403), which harm
                // nothing; whatever else is wrong, the copy itself will say.
                let _ = self.run_to_end(&unit, &args.concat(), jobs, id, stop);
            }
        }
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        let host = host.trim();
        let name = name_of(&copy.share, &copy.to);
        let mut parts = 0;
        let mut sent = 0;
        while let Some(part) = self.next_part(copy, source)? {
            let file = given.dir.join("without");
            std::fs::write(&file, super::parts::exclude_file(SHARE, &part.without))
                .map_err(|e| format!("{}: {e}", file.display()))?;
            let file = format!("{}/without", given.name);
            let args = [
                Sending::unit(&given, READS, &more),
                backup(server, copy, host, Some(&file)),
            ];
            let ran = self.run_to_end(&unit, &args.concat(), jobs, id, stop)?;
            let Some((added, _)) = ran.done else {
                if stop.load(Ordering::SeqCst) {
                    let words = match parts {
                        0 => "stopped: what was sent is there, and the next time goes on from it"
                            .into(),
                        1 => "stopped: one more part of the first copy is there".into(),
                        n => format!("stopped: {n} more parts of the first copy are there"),
                    };
                    return Ok((JobState::Cancelled, words, sent));
                }
                return Err(ran.why());
            };
            parts += 1;
            sent += added;
            let mut past = self.past.lock().unwrap();
            past.entry(name.clone()).or_default().upto = Some(super::parts::kept(&part.upto));
            self.keep_past(&past);
        }
        let args = [
            Sending::unit(&given, READS, &more),
            backup(server, copy, host, None),
        ];
        let ran = self.run_to_end(&unit, &args.concat(), jobs, id, stop)?;
        let new = ran.done.map_or(0, |(added, _)| added);
        if stop.load(Ordering::SeqCst) && ran.done.is_none() {
            return Ok((
                JobState::Cancelled,
                "stopped: what was sent is there, and the next time goes on from it".into(),
                new,
            ));
        }
        let Some((added, files)) = ran.done else {
            return Err(ran.why());
        };
        let added = added + sent;
        let mut words = format!(
            "{files} files are there as they are now; {} of them were new or changed",
            crate::notify::human_bytes(added)
        );
        if ran.code == Some(SOME_LEFT_OUT) {
            words.push_str(&format!(
                ". Some files could not be read, and are not in it: {}",
                ran.first_error()
            ));
            return Ok((JobState::Failed, words, added));
        }
        Ok((JobState::Done, words, added))
    }

    /// The next part of the first copy, as long as there is no whole one.
    fn next_part(&self, copy: &Copy, source: &Path) -> Result<Option<super::parts::Part>, String> {
        let known = {
            let past = self.past.lock().unwrap();
            let known = past.get(&name_of(&copy.share, &copy.to));
            known.cloned().unwrap_or_default()
        };
        // Those that were sent before there were parts were whole.
        if known.whole || known.runs.iter().any(|r| r.result == Ended::Done) {
            return Ok(None);
        }
        let from = known.upto.as_deref().and_then(super::parts::read);
        super::parts::next(
            &self.programs.host(source),
            from.as_deref(),
            part_bytes(copy.limit),
        )
        .map_err(|e| format!("share {}: {e}", copy.share))
    }

    /// After a copy came to its end: removes the old versions of all shares at
    /// that server, if it is open for that, which it is once a month if its
    /// owner allows it. Whether it did, and what there is to say of it.
    pub fn remove_old(
        &self,
        copy: &Copy,
        jobs: &FileJobs,
        id: u64,
        stop: &AtomicBool,
    ) -> Option<Result<String, String>> {
        // Less than its month: a sender that was set up some days after it was
        // invited would come too late for the first time otherwise.
        const SOON: u64 = 21 * 24 * 3600;
        let kept = self.kept();
        let to_it = |c: &&Copy| c.to == copy.to;
        let shares: Vec<&Copy> = kept.copies.iter().filter(to_it).collect();
        if !shares.iter().any(|c| c.keep.any()) {
            return None;
        }
        let now = crate::record::now();
        {
            let past = self.past.lock().unwrap();
            let last = |c: &&Copy| past.get(&name_of(&c.share, &c.to)).map(|p| p.removed);
            let last = shares.iter().filter_map(last).max().unwrap_or(0);
            if (last..last.saturating_add(SOON)).contains(&now) {
                return None;
            }
        }
        let mut server = kept.servers.iter().find(|s| s.name == copy.to)?.clone();
        server.port = super::receiving::REMOVING_PORT;
        // It sees within some seconds that a copy came, if it is time there.
        let wait = || {
            let since = Instant::now();
            loop {
                if stop.load(Ordering::SeqCst) || since.elapsed() > Duration::from_secs(60) {
                    return None;
                }
                if let Ok(at) = self.reach(&server) {
                    return Some(at);
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        };
        let at = wait()?;
        let key = kept.key.as_deref()?;
        let run = || -> Result<String, String> {
            let given = self.give(&server, at, key)?;
            let unit = format!("paritas-mirror-sending-{id}.service");
            let more = [
                format!("--unit={unit}"),
                "--description=Paritas: Mirror Backup, removing old copies".into(),
                "--property=SystemCallFilter=~kill pidfd_send_signal".into(),
                "--property=SystemCallErrorNumber=EPERM".into(),
                "--property=TimeoutStopSec=10".into(),
                "--setenv=RESTIC_CACHE_DIR=/tmp/cache".into(),
            ];
            // It lets nobody in until the state before is kept there, which
            // takes minutes with terabytes.
            let since = Instant::now();
            loop {
                let args = [Sending::unit(&given, "", &more), unlock(&server)];
                let ran = self.run_to_end(&unit, &args.concat(), jobs, id, stop)?;
                if ran.code == Some(0) {
                    break;
                }
                if since.elapsed() > Duration::from_secs(3600) || wait().is_none() {
                    return Err(ran.why());
                }
                std::thread::sleep(Duration::from_secs(10));
            }
            let mut asked: Vec<_> = shares.iter().filter_map(|c| forget(&server, c)).collect();
            asked.push(prune(&server));
            for what in asked {
                let args = [Sending::unit(&given, "", &more), what];
                let ran = self.run_to_end(&unit, &args.concat(), jobs, id, stop)?;
                if ran.code != Some(0) {
                    return Err(ran.why());
                }
            }
            Ok("old versions were removed there".into())
        };
        let done = run();
        if done.is_ok() {
            let mut past = self.past.lock().unwrap();
            let known = past.entry(name_of(&copy.share, &copy.to)).or_default();
            known.removed = now;
            self.keep_past(&past);
        }
        Some(done)
    }

    /// Gets a version of `share` back from a server, all of it or what is at
    /// `path` in it, into the empty folder `target`.
    #[allow(clippy::too_many_arguments)]
    pub fn restore(
        &self,
        to: &str,
        version: &str,
        path: &str,
        target: &Path,
        jobs: &FileJobs,
        id: u64,
        stop: &AtomicBool,
    ) -> Result<Outcome, String> {
        let kept = self.kept();
        let server = kept.servers.iter().find(|s| s.name == to);
        let server = server.ok_or("there is no such server")?;
        let key = kept.key.as_deref().ok_or("there is no key")?;
        let given = self.give(server, self.reach(server)?, key)?;
        let unit = format!("paritas-mirror-restoring-{id}.service");
        let more = [
            format!("--unit={unit}"),
            "--description=Paritas: Mirror Backup, getting files back".into(),
            format!(
                "--property=BindPaths={}",
                quoted(&[target, Path::new(TARGET)])
            ),
            "--setenv=RESTIC_PROGRESS_FPS=0.5".into(),
            "--property=TimeoutStopSec=10".into(),
        ];
        let args = [
            Sending::unit(&given, WRITES, &more),
            restore(server, version, path),
        ];
        let ran = self.run_to_end(&unit, &args.concat(), jobs, id, stop)?;
        if stop.load(Ordering::SeqCst) && ran.done.is_none() {
            let words = "stopped: some of the files are there, and the last one may not be whole";
            return Ok((JobState::Cancelled, words.into(), 0));
        }
        let Some((bytes, files)) = ran.done else {
            return Err(ran.why());
        };
        // Folders count too, so this is not an empty one.
        if files == 0 && !path.is_empty() {
            return Err(format!("there is nothing called {path} in that version"));
        }
        let mut words = format!(
            "{files} files, {}, are back",
            crate::notify::human_bytes(bytes)
        );
        if ran.code != Some(0) {
            words.push_str(&format!(". Not all went well: {}", ran.first_error()));
            return Ok((JobState::Failed, words, bytes));
        }
        Ok((JobState::Done, words, bytes))
    }

    /// Runs `systemd-run` with `args`, whose unit is called `unit`, to its end.
    fn run_to_end(
        &self,
        unit: &str,
        args: &[String],
        jobs: &FileJobs,
        id: u64,
        stop: &AtomicBool,
    ) -> Result<Ran, String> {
        let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
        let mut child = crate::fs::host_command("systemd-run")?
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run systemd-run: {e}"))?;
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let (out, err) = (out.expect("piped"), err.expect("piped"));
        let (ended, in_vain) = (AtomicBool::new(false), AtomicBool::new(false));
        // Since when it has got no further and says that it tries again.
        let stuck: Mutex<Option<Instant>> = Mutex::new(None);
        let mut ran = Ran::default();
        std::thread::scope(|s| {
            s.spawn(|| {
                while !ended.load(Ordering::SeqCst) {
                    let long = |t: Instant| t.elapsed() > IN_VAIN;
                    if stuck.lock().unwrap().is_some_and(long) {
                        in_vain.store(true, Ordering::SeqCst);
                    }
                    // Again until it has: the unit may not be there yet.
                    if stop.load(Ordering::SeqCst) || in_vain.load(Ordering::SeqCst) {
                        let _ = self.programs.run("systemctl", &["stop", unit]);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
            let (stuck, in_vain) = (&stuck, &in_vain);
            // What went wrong is said there: read meanwhile, or it would wait.
            let said_there = s.spawn(move || {
                let mut kept = Vec::new();
                // To its end, or restic is ended by what it cannot say.
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if hopeless(&line) {
                        in_vain.store(true, Ordering::SeqCst);
                    }
                    if line.contains("retrying after") {
                        stuck.lock().unwrap().get_or_insert_with(Instant::now);
                    }
                    if kept.len() < 200 {
                        kept.push(line);
                    }
                }
                kept
            });
            let mut last = 0;
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                match said(&line) {
                    Some(Said::Progress { done, total }) => {
                        if done > last {
                            last = done;
                            *stuck.lock().unwrap() = None;
                        }
                        jobs.update(id, |j| (j.bytes_done, j.bytes_total) = (done, total));
                    }
                    Some(Said::Done { added, files, .. }) => ran.done = Some((added, files)),
                    Some(Said::Error(_)) if ran.errors.len() < 20 => ran.errors.push(line),
                    _ => {}
                }
            }
            ran.errors.extend(said_there.join().unwrap_or_default());
            ended.store(true, Ordering::SeqCst);
        });
        ran.in_vain = in_vain.load(Ordering::SeqCst);
        ran.code = child.wait().ok().and_then(|s| s.code());
        Ok(ran)
    }
}

/// How restic ended.
#[derive(Debug, Default)]
struct Ran {
    /// The bytes and the files of its summary, if it came to one.
    done: Option<(u64, u64)>,
    code: Option<i32>,
    /// What it complained of, as it said it.
    errors: Vec<String>,
    /// Whether it was ended, as it tried in vain.
    in_vain: bool,
}

impl Ran {
    fn said(&self) -> String {
        self.errors.join("\n")
    }

    /// Why it came to no end.
    fn why(&self) -> String {
        let said = self.said();
        if self.in_vain && !self.errors.iter().any(|l| hopeless(l)) {
            return format!(
                "the other server did not answer any more for {} minutes",
                IN_VAIN.as_secs() / 60
            );
        }
        plainer(&said)
    }

    fn first_error(&self) -> String {
        let told = self.errors.iter().find_map(|l| match said(l) {
            Some(Said::Error(e)) => Some(e),
            _ => None,
        });
        told.unwrap_or_else(|| plainer(&self.said()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_some_hours_long() {
        assert_eq!(part_bytes(None), 50 << 30);
        assert_eq!(part_bytes(Some(1000)), 14_745_600_000);
        assert_eq!(part_bytes(Some(16)), 1 << 30);
        assert_eq!(part_bytes(Some(u32::MAX)), 50 << 30);
    }

    #[test]
    fn what_trying_again_does_not_help_against() {
        // As restic 0.18 said it.
        let full = "Save(<data/22da04ebec>) returned error, retrying after 16.37s: unexpected HTTP \
                    response (507): 507 Insufficient Storage";
        assert!(hopeless(full));
        let away = "Save(<data/22da04ebec>) returned error, retrying after 1.2s: Post \
                    \"https://x/\": dial tcp 192.0.2.7:8480: connect: connection refused";
        assert!(!hopeless(away) && away.contains("retrying after"));
    }

    #[test]
    fn paths_are_quoted_for_systemd() {
        let (a, b) = (Path::new("/mnt/user/my films"), Path::new("/share"));
        assert_eq!(quoted(&[a, b]), r#""/mnt/user/my films":"/share""#);
        // A colon in a name is not the one between the two.
        let odd = Path::new("/mnt/a:b\\\"c");
        assert_eq!(quoted(&[odd]), "\"/mnt/a\\:b\\\\\\\"c\"");
    }

    #[test]
    fn a_failure_is_told_of_once_and_then_weekly() {
        let day = 86_400;
        let run = |n: u64, result| Sent {
            started: n * day,
            ended: n * day + 60,
            result,
            message: "it is away".into(),
            bytes: 0,
        };
        // The newest first, as they are kept.
        let mut before = vec![run(1, Ended::Done)];
        let mut subjects = Vec::new();
        for n in 2..=15 {
            let now = run(n, Ended::Failed);
            if let Some((bad, subject, text)) = told("media", "attic", &now, &before) {
                assert!(bad);
                subjects.push((n, subject, text));
            }
            before.insert(0, now);
        }
        let days: Vec<u64> = subjects.iter().map(|s| s.0).collect();
        assert_eq!(days, [2, 8, 15]);
        assert_eq!(subjects[0].1, "Share media was not sent to attic");
        assert!(!subjects[0].2.contains("days old"), "{}", subjects[0].2);
        assert!(subjects[1].2.contains("6 days old"), "{}", subjects[1].2);
        // Stopped by the server's end is no failure, nor a success.
        assert_eq!(
            told("media", "attic", &run(16, Ended::CutShort), &before),
            None
        );
        let (bad, subject, _) = told("media", "attic", &run(17, Ended::Done), &before).unwrap();
        assert!(!bad && subject.ends_with("again"));
        before.insert(0, run(17, Ended::Done));
        assert_eq!(told("media", "attic", &run(18, Ended::Done), &before), None);
        // The first of all.
        let first = told("media", "attic", &run(1, Ended::Failed), &[]).unwrap();
        assert!(first.2.contains("no copy of it there yet"));
    }
}
