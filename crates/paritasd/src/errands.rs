//! Copies, moves, deletions, downloads and zips, each done by a process of its
//! own for the server.
//!
//! For the reason that [`crate::hands`] gives: a thread of the server that
//! waits for a disk which only the server answers for could never end, were the
//! server killed then. Such a process has none of the devices. It is told what
//! to do in one line of JSON, and tells how far it is in lines of its own, each
//! with the whole job; the server shows and keeps that. What has to be kept
//! before it goes on (what is in the trash, and how a step is undone) it
//! waits for. When the server ends, it stops at the next piece of a file.

use std::fs::File;
use std::io::{BufRead, BufReader, Error, Result, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::files::{Conflict, FileJob, FileJobs, FileOp, JobState, UndoStep};

/// How often the server is told how far a job is, at most.
const TELL_EVERY: Duration = Duration::from_millis(200);

/// What is to be done.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Work {
    /// A copy, a move or a deletion.
    Op(FileOp),
    /// Undo these steps.
    Undo(Vec<UndoStep>),
    /// Download `url` into the upload `temp`, to be called `name`.
    Fetch {
        place: String,
        temp: String,
        url: String,
        name: String,
        conflict: Conflict,
    },
}

/// The first line to the process.
#[derive(Debug, Serialize, Deserialize)]
enum Order {
    Job {
        mount_root: PathBuf,
        /// For whom, with their rights only (see [`crate::acting`]).
        who: Option<String>,
        job: Box<FileJob>,
        work: Work,
    },
    /// A zip of `items` in `place`, to its output.
    Zip {
        mount_root: PathBuf,
        who: Option<String>,
        place: String,
        items: Vec<String>,
    },
}

/// The lines that follow.
#[derive(Debug, Serialize, Deserialize)]
enum Word {
    /// What was told last is kept.
    Kept,
    /// Stop, soon.
    Stop,
}

/// What it tells.
#[derive(Debug, Serialize, Deserialize)]
struct Told {
    job: FileJob,
    /// It waits until this is kept.
    keep: bool,
}

fn write_line(to: &mut impl Write, line: &impl Serialize) -> Result<()> {
    let mut text = serde_json::to_vec(line)?;
    text.push(b'\n');
    to.write_all(&text)?;
    to.flush()
}

fn start(order: &Order, out: Stdio) -> Result<(Child, ChildStdin)> {
    // With the server's own rights, whoever it is for: it takes on theirs.
    let _rooted = crate::acting::rooted();
    let mut command = Command::new("/proc/self/exe");
    command.arg("errand").current_dir("/");
    let mut child = command.stdin(Stdio::piped()).stdout(out).spawn()?;
    let mut to = child
        .stdin
        .take()
        .ok_or_else(|| Error::other("no pipe to the process"))?;
    write_line(&mut to, order)?;
    Ok((child, to))
}

/// Has job `id` of `jobs` done in the background, for whom this thread works;
/// `stop` ends it.
pub(crate) fn send(
    mount_root: &Path,
    jobs: &Arc<FileJobs>,
    id: u64,
    stop: Arc<AtomicBool>,
    work: Work,
) -> std::result::Result<(), String> {
    let job = jobs.list().into_iter().find(|j| j.id == id);
    let order = Order::Job {
        mount_root: mount_root.to_path_buf(),
        who: crate::acting::name(),
        job: Box::new(job.ok_or("there is no such job")?),
        work,
    };
    let fail = |e: Error| {
        let why = format!("cannot start the job: {e}");
        jobs.end(id, JobState::Failed, why.clone());
        why
    };
    let (child, to) = start(&order, Stdio::piped()).map_err(fail)?;
    let jobs2 = Arc::clone(jobs);
    let _rooted = crate::acting::rooted();
    std::thread::Builder::new()
        .name("paritas-errand".into())
        .spawn(move || {
            follow(child, to, &jobs2, id, &stop);
            // It ended without a word.
            let open = |j: &FileJob| j.id == id && j.state == JobState::Running;
            if jobs2.list().iter().any(open) {
                let why = "stopped half way: the process that did it ended";
                jobs2.end(id, JobState::Failed, why.into());
            }
        })
        .map(|_| ())
        .map_err(fail)
}

/// Takes in what the process tells, until it ends.
fn follow(mut child: Child, mut to: ChildStdin, jobs: &FileJobs, id: u64, stop: &AtomicBool) {
    let Some(from) = child.stdout.take() else {
        return;
    };
    let (told, lines) = channel::<Told>();
    let reader = std::thread::Builder::new()
        .name("paritas-errand-told".into())
        .spawn(move || {
            for line in BufReader::new(from).lines().map_while(Result::ok) {
                let Ok(line) = serde_json::from_str(&line) else {
                    return;
                };
                if told.send(line).is_err() {
                    return;
                }
            }
        });
    if reader.is_err() {
        let _ = child.kill();
        return;
    }
    let mut asked = false;
    loop {
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(Told { job, keep }) if job.id == id => {
                let change = |j: &mut FileJob| *j = job;
                if keep {
                    jobs.update_saved(id, change);
                    let _ = write_line(&mut to, &Word::Kept);
                } else {
                    jobs.update(id, change);
                }
            }
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if !asked && stop.load(Ordering::SeqCst) {
            asked = true;
            let _ = write_line(&mut to, &Word::Stop);
        }
    }
    drop(to);
    let _ = child.wait();
}

/// Has a zip made as it is read, for whom this thread works: the end it is
/// read from.
pub(crate) fn zip(mount_root: &Path, place: &str, items: &[String]) -> Result<OwnedFd> {
    let order = Order::Zip {
        mount_root: mount_root.to_path_buf(),
        who: crate::acting::name(),
        place: place.into(),
        items: items.to_vec(),
    };
    let (mut child, to) = start(&order, Stdio::piped())?;
    let out = child
        .stdout
        .take()
        .ok_or_else(|| Error::other("no pipe from the process"))?;
    let _rooted = crate::acting::rooted();
    std::thread::Builder::new()
        .name("paritas-zip".into())
        .spawn(move || {
            // Kept open: were it closed, the server would be gone.
            let _to = to;
            let _ = child.wait();
        })?;
    Ok(out.into())
}

/// In the process: how the server is told of its job.
#[derive(Debug)]
pub(crate) struct Wire {
    kept: Mutex<Receiver<()>>,
    last: Mutex<Option<Instant>>,
}

impl Wire {
    /// Tells of `job`; if it is to be kept, waits until it is.
    pub(crate) fn tell(&self, job: FileJob, keep: bool) {
        let mut last = self.last.lock().unwrap();
        if !keep && last.is_some_and(|at| at.elapsed() < TELL_EVERY) {
            return;
        }
        *last = Some(Instant::now());
        let told = write_line(&mut std::io::stdout().lock(), &Told { job, keep });
        if keep && told.is_ok() {
            // An error: the server is gone, and the job stops for that.
            let _ = self.kept.lock().unwrap().recv();
        }
    }
}

/// The process: does the one thing that it is told on its input.
pub fn run() -> Result<()> {
    let mut lines = BufReader::new(std::io::stdin()).lines();
    let Some(order) = lines.next().transpose()? else {
        return Ok(());
    };
    let order: Order = serde_json::from_str(&order)?;
    let act = |who: Option<String>| {
        who.map(|who| crate::acting::begin(&who))
            .transpose()
            .map_err(Error::other)
    };
    match order {
        Order::Zip {
            mount_root,
            who,
            place,
            items,
        } => {
            // Whoever reads it going away ends the process, by SIGPIPE.
            let _acting = act(who)?;
            let out =
                File::from(std::os::fd::AsFd::as_fd(&std::io::stdout()).try_clone_to_owned()?);
            crate::files::write_zip(&mount_root, &place, &items, out).map_err(Error::other)
        }
        Order::Job {
            mount_root,
            who,
            job,
            work,
        } => {
            // SAFETY: setting a signal's disposition to ignore. The server going
            // away is seen on the input.
            unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
            let stop = Arc::new(AtomicBool::new(false));
            let (keeps, kept) = channel();
            let stopping = Arc::clone(&stop);
            std::thread::spawn(move || {
                for line in lines.map_while(Result::ok) {
                    match serde_json::from_str(&line) {
                        Ok(Word::Kept) => drop(keeps.send(())),
                        Ok(Word::Stop) => stopping.store(true, Ordering::SeqCst),
                        Err(_) => break,
                    }
                }
                // The server is gone.
                stopping.store(true, Ordering::SeqCst);
            });
            let id = job.id;
            let wire = Wire {
                kept: Mutex::new(kept),
                last: Mutex::default(),
            };
            let jobs = FileJobs::of_one(*job, wire);
            match act(who) {
                Ok(_acting) => crate::files::do_work(&mount_root, &jobs, id, &stop, work),
                Err(why) => jobs.end(id, JobState::Failed, why.to_string()),
            }
            Ok(())
        }
    }
}
