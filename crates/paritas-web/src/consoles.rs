//! The Console page's terminals: each is a shell `paritas serve` opened
//! (see [`paritasd::console`]), whose bytes are relayed to and from the
//! browser. One lasts while the page is reloaded or left, and ends with
//! the login that opened it.
//!
//! The screens of virtual machines ([`paritasd::vms`]) are relayed the same
//! way: VNC connections, which nothing may be missing from, so what the
//! browser has not read is never dropped, and one ends when it is left.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// A shell's terminal, as the backend opens it.
pub trait Terminal: Send + Sync {
    /// Reads what the shell wrote, waiting up to `wait`: `None` if it wrote
    /// nothing, 0 bytes once it has ended.
    fn read(&self, buf: &mut [u8], wait: Duration) -> io::Result<Option<usize>>;
    /// Types `data`, for up to `wait`.
    fn write_all(&self, data: &[u8], wait: Duration) -> io::Result<()>;
    /// Changes its size.
    fn resize(&self, cols: u16, rows: u16) -> io::Result<()>;
}

#[cfg(target_os = "linux")]
impl Terminal for paritasd::console::Terminal {
    fn read(&self, buf: &mut [u8], wait: Duration) -> io::Result<Option<usize>> {
        self.read(buf, wait)
    }
    fn write_all(&self, data: &[u8], wait: Duration) -> io::Result<()> {
        self.write_all(data, wait)
    }
    fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        self.resize(cols, rows)
    }
}

/// A virtual machine's screen: a VNC connection.
#[cfg(unix)]
#[derive(Debug)]
pub struct Screen(pub std::os::unix::net::UnixStream);

#[cfg(unix)]
impl Terminal for Screen {
    fn read(&self, buf: &mut [u8], wait: Duration) -> io::Result<Option<usize>> {
        self.0.set_read_timeout(Some(wait))?;
        match io::Read::read(&mut &self.0, buf) {
            Ok(n) => Ok(Some(n)),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    fn write_all(&self, data: &[u8], wait: Duration) -> io::Result<()> {
        self.0.set_write_timeout(Some(wait))?;
        io::Write::write_all(&mut &self.0, data)
    }
    fn resize(&self, _: u16, _: u16) -> io::Result<()> {
        Ok(())
    }
}

/// What a relayed connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A shell, kept while the page is left.
    Shell,
    /// A machine's screen, which ends when it is.
    Screen,
}

/// How long a screen waits for its first reader, or for one to come back.
const UNWATCHED: Duration = Duration::from_secs(20);

/// Output kept to draw a terminal again after a reload.
const KEPT: usize = 256 << 10;

/// How far output may run ahead of the browser reading it: past that the
/// shell waits, as on a slow terminal, but no longer than [`STALL`].
const AHEAD: u64 = 128 << 10;
const STALL: Duration = Duration::from_secs(5);

/// At most this many terminals open at once.
const MAX_CONSOLES: usize = 8;

/// How long typing waits for a program that is not reading.
const TYPE_WAIT: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Output {
    data: VecDeque<u8>,
    /// Where `data` starts, in bytes since the terminal was opened.
    start: u64,
    ended: bool,
}

impl Output {
    fn end(&self) -> u64 {
        self.start + self.data.len() as u64
    }
}

/// An open terminal.
pub(crate) struct Console {
    /// The login that opened it, the only one that may use it.
    owner: String,
    opened: Instant,
    kind: Kind,
    /// The Docker container its shell is in, and whether as root there.
    container: Option<(String, bool)>,
    /// When someone last read it.
    watched: Mutex<Instant>,
    terminal: Box<dyn Terminal>,
    output: Mutex<Output>,
    /// Told of new output, and of its end.
    more: Notify,
    closed: AtomicBool,
    /// The stream being sent (a later one takes over), and how far it got.
    stream: AtomicU64,
    sent: AtomicU64,
    /// Whether that stream is still being sent.
    attached: AtomicBool,
}

/// What a stream sends next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// These bytes, up to this place.
    Bytes(Vec<u8>, u64),
    /// Nothing yet.
    Wait,
    /// Nothing more: the shell ended, or another stream took over.
    End,
}

impl Console {
    /// Copies the shell's output to `output` until it ends or is closed.
    fn relay(&self) {
        let mut buf = [0u8; 16 << 10];
        while !self.closed.load(Ordering::SeqCst) {
            match self.terminal.read(&mut buf, Duration::from_millis(500)) {
                Ok(None) => {}
                Ok(Some(n)) if n > 0 => {
                    let mut o = self.output.lock().unwrap();
                    o.data.extend(&buf[..n]);
                    let over = o.data.len().saturating_sub(KEPT);
                    o.data.drain(..over);
                    o.start += over as u64;
                    let end = o.end();
                    drop(o);
                    self.more.notify_waiters();
                    let since = Instant::now();
                    while end.saturating_sub(self.sent.load(Ordering::SeqCst)) > AHEAD
                        && !self.closed.load(Ordering::SeqCst)
                        && (self.kind == Kind::Screen
                            || self.attached.load(Ordering::SeqCst) && since.elapsed() < STALL)
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                _ => break,
            }
        }
        self.output.lock().unwrap().ended = true;
        self.more.notify_waiters();
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.more.notify_waiters();
    }

    fn ended(&self) -> bool {
        self.closed.load(Ordering::SeqCst) || self.output.lock().unwrap().ended
    }

    /// Starts a stream at `from` (or the oldest output kept): its number,
    /// where it starts, and where the output written so far ends.
    pub(crate) fn attach(&self, from: u64) -> (u64, u64, u64) {
        let (at, end) = {
            let o = self.output.lock().unwrap();
            (from.clamp(o.start, o.end()), o.end())
        };
        self.sent.store(at, Ordering::SeqCst);
        let stream = self.stream.fetch_add(1, Ordering::SeqCst) + 1;
        self.attached.store(true, Ordering::SeqCst);
        self.more.notify_waiters();
        (stream, at, end)
    }

    /// Stream `stream` is no longer sent.
    pub(crate) fn detach(&self, stream: u64) {
        if self.stream.load(Ordering::SeqCst) == stream {
            self.attached.store(false, Ordering::SeqCst);
        }
    }

    /// What stream `stream`, which has sent up to `at`, sends next.
    pub(crate) fn next(&self, stream: u64, at: u64) -> Next {
        if self.stream.load(Ordering::SeqCst) != stream || self.closed.load(Ordering::SeqCst) {
            return Next::End;
        }
        self.sent.store(at, Ordering::SeqCst);
        *self.watched.lock().unwrap() = Instant::now();
        let o = self.output.lock().unwrap();
        let skip = at.saturating_sub(o.start) as usize;
        if skip < o.data.len() {
            return Next::Bytes(o.data.range(skip..).copied().collect(), o.end());
        }
        if o.ended { Next::End } else { Next::Wait }
    }

    /// Waits for more output, or a few seconds.
    pub(crate) async fn wait(&self, stream: u64, at: u64) {
        let more = self.more.notified();
        tokio::pin!(more);
        more.as_mut().enable();
        // Between looking and waiting, something may have come.
        if self.next(stream, at) == Next::Wait {
            let _ = tokio::time::timeout(Duration::from_secs(5), more).await;
        }
    }
}

/// The terminals open.
#[derive(Default)]
pub(crate) struct Consoles(Mutex<HashMap<String, Arc<Console>>>);

impl Consoles {
    /// Keeps a terminal opened by login `owner`: its ID.
    pub(crate) fn add(
        &self,
        owner: &str,
        kind: Kind,
        container: Option<(String, bool)>,
        open: impl FnOnce() -> Result<Box<dyn Terminal>, String>,
    ) -> Result<String, String> {
        let mut all = self.0.lock().unwrap();
        all.retain(|_, c| !c.ended());
        if all.len() >= MAX_CONSOLES {
            return Err(format!("{MAX_CONSOLES} consoles are open: close one first"));
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| format!("no randomness: {e}"))?;
        let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let console = Arc::new(Console {
            owner: owner.into(),
            opened: Instant::now(),
            kind,
            container,
            watched: Mutex::new(Instant::now()),
            terminal: open()?,
            output: Mutex::default(),
            more: Notify::new(),
            closed: AtomicBool::new(false),
            stream: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            attached: AtomicBool::new(false),
        });
        all.insert(id.clone(), console.clone());
        std::thread::spawn(move || console.relay());
        Ok(id)
    }

    /// Terminal `id`, if `owner` opened it.
    pub(crate) fn get(&self, owner: &str, id: &str) -> Result<Arc<Console>, String> {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .filter(|c| c.owner == owner)
            .cloned()
            .ok_or_else(|| "that console is closed".into())
    }

    /// The shells `owner` has that run, oldest first: each one's ID, and
    /// the container it is in, if it is.
    #[allow(clippy::type_complexity)]
    pub(crate) fn of(&self, owner: &str) -> Vec<(String, Option<(String, bool)>)> {
        let all = self.0.lock().unwrap();
        let mut mine: Vec<_> = all
            .iter()
            .filter(|(_, c)| c.owner == owner && c.kind == Kind::Shell && !c.ended())
            .map(|(id, c)| (c.opened, id, &c.container))
            .collect();
        mine.sort();
        mine.into_iter()
            .map(|(_, id, container)| (id.clone(), container.clone()))
            .collect()
    }

    /// Types `data` into terminal `id`.
    pub(crate) fn input(&self, owner: &str, id: &str, data: &[u8]) -> Result<(), String> {
        let c = self.get(owner, id)?;
        c.terminal
            .write_all(data, TYPE_WAIT)
            .map_err(|e| match e.kind() {
                io::ErrorKind::TimedOut => {
                    "the program running is not reading what is typed".into()
                }
                _ => format!("the console has ended: {e}"),
            })
    }

    /// Changes terminal `id`'s size.
    pub(crate) fn resize(&self, owner: &str, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let c = self.get(owner, id)?;
        c.terminal
            .resize(cols, rows)
            .map_err(|e| format!("the console has ended: {e}"))
    }

    /// Closes every shell, whoever opened it; machines' screens stay.
    pub(crate) fn close_shells(&self) {
        self.0.lock().unwrap().retain(|_, c| {
            let shell = c.kind == Kind::Shell;
            if shell {
                c.close();
            }
            !shell
        });
    }

    /// Closes terminal `id`: its shell is hung up on.
    pub(crate) fn close(&self, owner: &str, id: &str) -> Result<(), String> {
        self.get(owner, id)?.close();
        self.0.lock().unwrap().remove(id);
        Ok(())
    }

    /// Closes those whose login has ended, and screens nobody watches.
    pub(crate) fn reap(&self, live: impl Fn(&str) -> bool) {
        self.0.lock().unwrap().retain(|_, c| {
            let left = c.kind == Kind::Screen
                && !c.attached.load(Ordering::SeqCst)
                && c.watched.lock().unwrap().elapsed() > UNWATCHED;
            let keep = live(&c.owner) && !left;
            if !keep {
                c.close();
            }
            keep
        });
    }
}
