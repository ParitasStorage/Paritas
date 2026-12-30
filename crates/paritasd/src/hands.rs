//! The process that moves files between the disks for the server.
//!
//! The server answers for its disks itself. A thread of it that waits for one
//! of them, in the middle of writing a file, cannot be ended: were the server
//! killed then, nobody would be left to answer it, and the kernel keeps the
//! devices from the next server as long as any thread of this one is there. So
//! what goes over many files is done by a process of its own, which has none
//! of the devices: the server can end at any time, and what this one waits for
//! is answered by the next.
//!
//! It is told what to do in lines of JSON, one after the other, and answers
//! each. It ends when the server does, after the file it is at, and the one
//! that follows waits for that ([`Orders::lock`]).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::cache::{Double, Moved, TreeFile, Went};
use crate::undelete::Deleted;

/// A path, which need not be text: each byte as the character of that number.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Raw(PathBuf);

impl Raw {
    fn of(path: &Path) -> Raw {
        Raw(path.to_owned())
    }
}

impl Serialize for Raw {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let bytes = self.0.as_os_str().as_encoded_bytes();
        let text: String = bytes.iter().map(|b| char::from(*b)).collect();
        to.serialize_str(&text)
    }
}

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Raw, D::Error> {
        let text = String::deserialize(from)?;
        let bytes: Result<Vec<u8>, _> = text.chars().map(|c| u8::try_from(u32::from(c))).collect();
        let bytes = bytes.map_err(|_| serde::de::Error::custom("not a path"))?;
        let path: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(bytes);
        Ok(Raw(path.into()))
    }
}

/// What is to be done.
#[derive(Debug, Serialize, Deserialize)]
enum Job {
    /// [`crate::cache::move_one`].
    Move {
        from: Raw,
        to: Raw,
        rel: Raw,
        link_to: Option<Raw>,
        verify: bool,
    },
    /// [`crate::cache::end_double`].
    EndDouble {
        first: Raw,
        second: Raw,
        rel: Raw,
        clean: bool,
    },
    /// [`crate::cache::clear_temp`].
    ClearTemp(Raw),
    /// [`crate::shares::make_share_dir`].
    ShareDir(Raw),
    /// [`crate::cache::make_folders`].
    Folders { from: Raw, to: Raw, rel: Raw },
    /// [`crate::cache::remove_folder`], if it is empty.
    Remove { root: Raw, rel: Raw },
    /// Whether a folder is there and empty.
    Empty { root: Raw, rel: Raw },
    /// [`crate::cache::tree`].
    Tree(Raw),
    /// [`crate::undelete::bring_back`].
    BringBack {
        device: Raw,
        file: Deleted,
        pieces: Vec<crate::undelete::Piece>,
        top: Raw,
    },
}

/// What came of it.
#[derive(Debug, Serialize, Deserialize)]
enum Answer {
    Done,
    Is(bool),
    Moved(Went),
    Skipped(String),
    Double(Option<Double>),
    Tree(Vec<(Raw, u64, (u64, u64))>, Vec<Raw>),
    /// The system's number for what went wrong, if it has one, and the words.
    Failed(Option<i32>, String),
}

/// A line to the process.
#[derive(Debug, Serialize, Deserialize)]
enum Line {
    Do(Box<Job>),
    /// End the one under way, soon.
    Stop,
}

pub use sys::*;

mod sys {
    use super::*;
    use std::io::{BufRead, BufReader, Error, ErrorKind, Result, Write};
    use std::os::fd::AsRawFd;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// The process, for the server: started when it is first needed.
    #[derive(Debug, Default)]
    pub struct Orders {
        /// What the process holds while it is there, so that no other one of
        /// the same server works beside it.
        lock: Option<PathBuf>,
        process: Mutex<Option<Process>>,
    }

    #[derive(Debug)]
    struct Process {
        child: Child,
        to: ChildStdin,
        answers: Receiver<Answer>,
    }

    impl Drop for Process {
        fn drop(&mut self) {
            // It ends when it is told nothing more; not waited for long, as it
            // may be waiting for a disk.
            let _ = self.child.kill();
            let _ = self.child.try_wait();
        }
    }

    fn start(lock: Option<&Path>) -> Result<Process> {
        let mut command = Command::new("/proc/self/exe");
        command.arg("hands").args(lock).current_dir("/");
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn()?;
        let gone = || Error::other("the process that moves files has no pipes");
        let to = child.stdin.take().ok_or_else(gone)?;
        let from = child.stdout.take().ok_or_else(gone)?;
        let (told, answers) = channel();
        std::thread::Builder::new()
            .name("paritas-hands".into())
            .spawn(move || {
                for line in BufReader::new(from).lines().map_while(Result::ok) {
                    let Ok(answer) = serde_json::from_str(&line) else {
                        return;
                    };
                    if told.send(answer).is_err() {
                        return;
                    }
                }
            })?;
        Ok(Process { child, to, answers })
    }

    fn say(to: &mut ChildStdin, line: &Line) -> Result<()> {
        let mut text = serde_json::to_vec(line)?;
        text.push(b'\n');
        to.write_all(&text)?;
        to.flush()
    }

    impl Orders {
        /// For a server whose processes hold `lock`.
        pub fn new(lock: Option<PathBuf>) -> Orders {
            Orders {
                lock,
                process: Mutex::default(),
            }
        }

        /// Has `job` done, and waits for it.
        fn have(&self, job: Job, stop: &dyn Fn() -> bool) -> Result<Answer> {
            let mut process = self.process.lock().unwrap();
            if let Some(p) = process.as_mut() {
                if !matches!(p.child.try_wait(), Ok(None)) {
                    *process = None;
                }
            }
            let p = match process.as_mut() {
                Some(p) => p,
                None => process.insert(start(self.lock.as_deref())?),
            };
            let answer = (|| {
                say(&mut p.to, &Line::Do(Box::new(job)))?;
                let mut asked = false;
                loop {
                    match p.answers.recv_timeout(Duration::from_millis(100)) {
                        Ok(answer) => return Ok(answer),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => {
                            return Err(Error::other("the process that moves files ended"));
                        }
                    }
                    if !asked && stop() {
                        asked = true;
                        say(&mut p.to, &Line::Stop)?;
                    }
                }
            })();
            if answer.is_err() {
                *process = None;
            }
            match answer? {
                Answer::Failed(Some(number), _) => Err(Error::from_raw_os_error(number)),
                Answer::Failed(None, why) => Err(Error::other(why)),
                answer => Ok(answer),
            }
        }

        fn done(&self, job: Job) -> Result<()> {
            self.have(job, &|| false).map(drop)
        }

        /// [`crate::cache::move_one`].
        pub fn move_one(
            &self,
            from: &Path,
            to: &Path,
            rel: &Path,
            link_to: Option<&Path>,
            verify: bool,
            stop: &dyn Fn() -> bool,
        ) -> Result<Moved> {
            let job = Job::Move {
                from: Raw::of(from),
                to: Raw::of(to),
                rel: Raw::of(rel),
                link_to: link_to.map(Raw::of),
                verify,
            };
            match self.have(job, stop)? {
                Answer::Moved(went) => Ok(Moved::Done(went)),
                Answer::Skipped(why) => Ok(Moved::Skipped(why)),
                _ => Err(unexpected()),
            }
        }

        /// [`crate::cache::end_double`].
        pub fn end_double(
            &self,
            first: &Path,
            second: &Path,
            rel: &Path,
            clean: bool,
            stop: &dyn Fn() -> bool,
        ) -> Result<Option<Double>> {
            let job = Job::EndDouble {
                first: Raw::of(first),
                second: Raw::of(second),
                rel: Raw::of(rel),
                clean,
            };
            match self.have(job, stop)? {
                Answer::Double(what) => Ok(what),
                _ => Err(unexpected()),
            }
        }

        /// [`crate::cache::clear_temp`].
        pub fn clear_temp(&self, root: &Path) -> Result<()> {
            self.done(Job::ClearTemp(Raw::of(root)))
        }

        /// [`crate::shares::make_share_dir`].
        pub fn make_share_dir(&self, dir: &Path) -> std::result::Result<(), String> {
            self.done(Job::ShareDir(Raw::of(dir)))
                .map_err(|e| e.to_string())
        }

        /// [`crate::cache::make_folders`].
        pub fn make_folders(&self, from: &Path, to: &Path, rel: &Path) -> Result<()> {
            self.done(Job::Folders {
                from: Raw::of(from),
                to: Raw::of(to),
                rel: Raw::of(rel),
            })
        }

        /// [`crate::cache::remove_folder`].
        pub fn remove_folder(&self, root: &Path, rel: &Path) -> Result<()> {
            self.done(Job::Remove {
                root: Raw::of(root),
                rel: Raw::of(rel),
            })
        }

        /// Whether the folder `rel` of `root` is there, and empty.
        pub fn is_empty(&self, root: &Path, rel: &Path) -> bool {
            let job = Job::Empty {
                root: Raw::of(root),
                rel: Raw::of(rel),
            };
            matches!(self.have(job, &|| false), Ok(Answer::Is(true)))
        }

        /// [`crate::cache::tree`]; nothing if it cannot be read.
        pub fn tree(&self, root: &Path) -> (Vec<TreeFile>, Vec<PathBuf>) {
            match self.have(Job::Tree(Raw::of(root)), &|| false) {
                Ok(Answer::Tree(files, folders)) => (
                    files.into_iter().map(|(p, s, id)| (p.0, s, id)).collect(),
                    folders.into_iter().map(|p| p.0).collect(),
                ),
                Ok(_) => Default::default(),
                Err(e) => {
                    eprintln!("paritasd: {}: {e}", root.display());
                    Default::default()
                }
            }
        }

        /// [`crate::undelete::bring_back`], from `device`.
        pub fn bring_back(
            &self,
            device: &Path,
            file: &Deleted,
            top: &Path,
            stop: &dyn Fn() -> bool,
        ) -> Result<()> {
            let job = Job::BringBack {
                device: Raw::of(device),
                pieces: file.pieces.clone(),
                file: file.clone(),
                top: Raw::of(top),
            };
            match self.have(job, stop)? {
                Answer::Skipped(why) => Err(Error::new(ErrorKind::Interrupted, why)),
                _ => Ok(()),
            }
        }
    }

    fn unexpected() -> Error {
        Error::other("the process that moves files gave another answer")
    }

    /// Does one.
    fn work(job: Job, stop: &AtomicBool) -> Result<Answer> {
        use crate::cache;
        let stops = || stop.load(Ordering::SeqCst);
        Ok(match job {
            Job::Move {
                from,
                to,
                rel,
                link_to,
                verify,
            } => {
                let link_to = link_to.as_ref().map(|l| l.0.as_path());
                match cache::move_one(&from.0, &to.0, &rel.0, link_to, verify, &stops)? {
                    Moved::Done(went) => Answer::Moved(went),
                    Moved::Skipped(why) => Answer::Skipped(why),
                }
            }
            Job::EndDouble {
                first,
                second,
                rel,
                clean,
            } => Answer::Double(cache::end_double(
                &first.0, &second.0, &rel.0, clean, &stops,
            )?),
            Job::ClearTemp(root) => {
                cache::clear_temp(&root.0)?;
                Answer::Done
            }
            Job::ShareDir(dir) => {
                crate::shares::make_share_dir(&dir.0).map_err(Error::other)?;
                Answer::Done
            }
            Job::Folders { from, to, rel } => {
                cache::make_folders(&from.0, &to.0, &rel.0)?;
                Answer::Done
            }
            Job::Remove { root, rel } => {
                cache::remove_folder(&root.0, &rel.0)?;
                Answer::Done
            }
            Job::Empty { root, rel } => {
                Answer::Is(cache::Folder::open(&root.0, &rel.0).is_ok_and(|f| f.is_empty()))
            }
            Job::Tree(root) => {
                let (files, folders) = cache::tree(&root.0);
                Answer::Tree(
                    files
                        .into_iter()
                        .map(|(p, s, id)| (Raw(p), s, id))
                        .collect(),
                    folders.into_iter().map(Raw).collect(),
                )
            }
            Job::BringBack {
                device,
                mut file,
                pieces,
                top,
            } => {
                file.pieces = pieces;
                let mut disk = std::fs::File::open(&device.0)?;
                let go_on = &mut || match stops() {
                    true => Err(Error::from(ErrorKind::Interrupted)),
                    false => Ok(()),
                };
                match crate::undelete::bring_back(&mut disk, &file, &top.0, go_on) {
                    Err(e) if e.kind() == ErrorKind::Interrupted => {
                        Answer::Skipped("it was stopped".into())
                    }
                    done => {
                        done?;
                        Answer::Done
                    }
                }
            }
        })
    }

    /// The process: does what it is told on its input until that ends, while
    /// it holds `lock`.
    pub fn run(lock: Option<&Path>) -> Result<()> {
        crate::cache::ignore_lease_signal();
        let held = match lock {
            Some(lock) => {
                let file = std::fs::File::options()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(lock)?;
                // One of a server that died may still be at its last file.
                // SAFETY: a plain system call on an open descriptor.
                while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
                    let e = Error::last_os_error();
                    if e.kind() != ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
                Some(file)
            }
            None => None,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (told, jobs) = channel();
        let stopping = Arc::clone(&stop);
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                match serde_json::from_str(&line) {
                    Ok(Line::Do(job)) => {
                        stopping.store(false, Ordering::SeqCst);
                        if told.send(job).is_err() {
                            return;
                        }
                    }
                    Ok(Line::Stop) => stopping.store(true, Ordering::SeqCst),
                    Err(_) => break,
                }
            }
            // The server is gone.
            stopping.store(true, Ordering::SeqCst);
        });
        for job in jobs {
            let answer = work(*job, &stop)
                .unwrap_or_else(|e| Answer::Failed(e.raw_os_error(), e.to_string()));
            let mut text = serde_json::to_vec(&answer)?;
            text.push(b'\n');
            let mut out = std::io::stdout().lock();
            out.write_all(&text)?;
            out.flush()?;
        }
        drop(held);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_name_gets_through() {
        use std::os::unix::ffi::OsStringExt;
        let odd = std::ffi::OsString::from_vec(b"a \xff\xfe\n\"\xc3\xa4/b".to_vec());
        let text = serde_json::to_string(&Raw(odd.clone().into())).unwrap();
        assert!(!text.contains('\n'));
        let back: Raw = serde_json::from_str(&text).unwrap();
        assert_eq!(back.0.into_os_string(), odd);
        assert!(serde_json::from_str::<Raw>("\"\u{20ac}\"").is_err());
    }
}
