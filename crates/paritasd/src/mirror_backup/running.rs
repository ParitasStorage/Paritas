//! Sending a copy: restic in its unit, with what it says turned into a job's
//! progress, and how it went kept.

use super::sending::{
    Copy, Kept, Past, READS, SHARE, Sending, Sent, TARGET, WRITES, backup, name_of, plainer,
    restore,
};
use super::{Said, said};
use crate::files::{FileJobs, JobState};
use crate::plans::{Ended, Local};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How many past runs are kept of each copy.
const RUNS: usize = 20;
/// restic's exit code for a copy that is there, but for some files that could
/// not be read.
const SOME_LEFT_OUT: i32 = 3;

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
                !running.contains(&name)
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

    /// Notes that `copy` is being sent: `false` if it is already.
    pub fn begin(&self, copy: &Copy) -> bool {
        let name = name_of(&copy.share, &copy.to);
        let mut running = self.running.lock().unwrap();
        if running.contains(&name) {
            return false;
        }
        running.push(name);
        true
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
        let given = self.give(server, Sending::reach(server)?, key)?;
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
            // It keeps what it sent when it is asked to stop, if it has the time.
            "--property=KillSignal=SIGINT".into(),
            "--property=TimeoutStopSec=30".into(),
        ];
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        let args = [
            Sending::unit(&given, READS, &more),
            backup(server, copy, host.trim()),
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
            return Err(plainer(&ran.said()));
        };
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
        let given = self.give(server, Sending::reach(server)?, key)?;
        let unit = format!("paritas-mirror-restoring-{id}.service");
        let more = [
            format!("--unit={unit}"),
            "--description=Paritas: Mirror Backup, getting files back".into(),
            format!(
                "--property=BindPaths={}",
                quoted(&[target, Path::new(TARGET)])
            ),
            "--setenv=RESTIC_PROGRESS_FPS=0.5".into(),
            "--property=TimeoutStopSec=30".into(),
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
            return Err(plainer(&ran.said()));
        };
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
        let ended = AtomicBool::new(false);
        let mut ran = Ran::default();
        std::thread::scope(|s| {
            s.spawn(|| {
                while !ended.load(Ordering::SeqCst) {
                    // Again until it has: the unit may not be there yet.
                    if stop.load(Ordering::SeqCst) {
                        let _ = self.programs.run("systemctl", &["stop", unit]);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
            // What went wrong is said there: read meanwhile, or it would wait.
            let said_there = s.spawn(move || {
                let mut kept = Vec::new();
                // To its end, or restic is ended by what it cannot say.
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if kept.len() < 200 {
                        kept.push(line);
                    }
                }
                kept
            });
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                match said(&line) {
                    Some(Said::Progress { done, total }) => {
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
}

impl Ran {
    fn said(&self) -> String {
        self.errors.join("\n")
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
