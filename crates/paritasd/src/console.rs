//! A terminal running root's shell, for the web page's Console.
//!
//! The server opens it (it is root, outside the web server's sandbox) and
//! passes the terminal's master side over the control socket, as it does
//! open files; the web server only relays bytes. The shell runs in a
//! systemd scope of its own, so that it neither ends with nor holds up
//! `paritas.service`, and gets a hangup once the master side is closed.
//!
//! A shell in a Docker container ([`open_in_container`]) is started by the
//! engine, not by the `docker exec` on the terminal, and would go on when
//! that ends: it is known by a mark in its environment, and hung up on.

/// A terminal's size, kept to what programs cope with.
pub fn size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(2, 500), rows.clamp(2, 300))
}

/// Set in the shell's environment (to `web`), so that scripts can tell.
pub const MARK: &str = "PARITAS_CONSOLE";

/// Root's shell and home folder, from `/etc/passwd`.
pub fn root_shell(passwd: &str) -> (String, String) {
    let field = |n: usize| {
        passwd
            .lines()
            .find(|l| l.starts_with("root:"))
            .and_then(|l| l.split(':').nth(n))
            .filter(|f| f.starts_with('/'))
            .map(str::to_string)
    };
    (
        field(6).unwrap_or_else(|| "/bin/bash".into()),
        field(5).unwrap_or_else(|| "/root".into()),
    )
}

/// The best shell a container has: `bash`, or else `sh`.
const ANY_SHELL: &str = "command -v bash > /dev/null 2>&1 && exec bash; exec sh";

/// The arguments of `docker` that start a shell in container `name`, its
/// environment marked with `mark`.
pub fn exec_args(name: &str, root: bool, mark: &str) -> Vec<String> {
    let mark = format!("{MARK}={mark}");
    let mut args = vec![
        "exec",
        "--interactive",
        "--tty",
        "--env",
        "TERM=xterm-256color",
        "--env",
        &mark,
    ];
    if root {
        args.extend(["--user", "0"]);
    }
    args.extend([name, "sh", "-c", ANY_SHELL]);
    args.into_iter().map(str::to_string).collect()
}

#[cfg(target_os = "linux")]
pub use linux::{Terminal, open, open_in_container};

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::io::{Error, ErrorKind, Result as IoResult};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn winsize(cols: u16, rows: u16) -> libc::winsize {
        let (cols, rows) = size(cols, rows);
        libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }
    }

    /// Opens a terminal running root's login shell: its master side.
    pub fn open(cols: u16, rows: u16) -> Result<OwnedFd, String> {
        let passwd = std::fs::read_to_string(crate::shares::host_path(Path::new("/etc/passwd")))
            .unwrap_or_default();
        let (shell, home) = root_shell(&passwd);
        let mut cmd = scope()?;
        cmd.args([&shell, "-l"]);
        cmd.env("HOME", &home).env("SHELL", &shell).current_dir("/");
        start(cmd, cols, rows, || {})
    }

    /// `systemd-run`, for a program in a scope of its own.
    fn scope() -> Result<Command, String> {
        let mut cmd = crate::fs::host_command("systemd-run")?;
        // An interactive shell ignores SIGTERM: at shutdown it gets a
        // hangup too, and is not waited for long.
        cmd.args([
            "--scope",
            "--quiet",
            "--collect",
            "--description=Paritas web console",
            "--property=SendSIGHUP=yes",
            "--property=TimeoutStopSec=5s",
            "--",
        ]);
        Ok(cmd)
    }

    /// Opens a terminal running a shell in Docker container `name`, as its
    /// root or as its own user: the terminal's master side.
    pub fn open_in_container(
        name: &str,
        root: bool,
        cols: u16,
        rows: u16,
    ) -> Result<OwnedFd, String> {
        let mark = crate::random::uuid_v4().to_string();
        let mut cmd = scope()?;
        cmd.arg("docker").args(exec_args(name, root, &mark));
        cmd.env("HOME", "/root").current_dir("/");
        start(cmd, cols, rows, move || hang_up(&mark))
    }

    /// Hangs up on every program with `mark` in its environment, as a
    /// terminal that goes away does; what was started to outlive its shell
    /// (`nohup`) goes on.
    pub(super) fn hang_up(mark: &str) {
        let wanted = format!("{MARK}={mark}").into_bytes();
        let Ok(all) = std::fs::read_dir("/proc") else {
            return;
        };
        for p in all.flatten() {
            let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
                continue;
            };
            let marked = std::fs::read(p.path().join("environ"))
                .is_ok_and(|env| env.split(|b| *b == 0).any(|v| v == wanted));
            if marked {
                // SAFETY: a signal to one process; a stopped one is woken
                // to take it.
                unsafe {
                    libc::kill(pid, libc::SIGHUP);
                    libc::kill(pid, libc::SIGCONT);
                }
            }
        }
    }

    /// Runs `cmd` on a new terminal, which it controls: the master side.
    /// `after` is done once it has ended.
    pub(super) fn start(
        mut cmd: Command,
        cols: u16,
        rows: u16,
        after: impl FnOnce() + Send + 'static,
    ) -> Result<OwnedFd, String> {
        let (mut master, mut slave): (RawFd, RawFd) = (-1, -1);
        let size = winsize(cols, rows);
        // SAFETY: both descriptors are valid places to write to, and the
        // name and settings are not asked for.
        let made = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        };
        if made != 0 {
            return Err(format!(
                "cannot open a terminal: {}",
                Error::last_os_error()
            ));
        }
        // SAFETY: openpty just made them; nothing else owns them.
        let (master, slave) =
            unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        for fd in [&master, &slave] {
            // SAFETY: a descriptor this owns; not passed on to other
            // programs the server starts.
            unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let copy = |fd: &OwnedFd| {
            fd.try_clone()
                .map(Stdio::from)
                .map_err(|e| format!("cannot open a terminal: {e}"))
        };
        let home = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned())))
            .collect::<Vec<_>>();
        cmd.env_clear()
            .env(
                "PATH",
                "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            )
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("LANG", "C.UTF-8")
            .env("USER", "root")
            .env("LOGNAME", "root")
            .env(MARK, "web")
            .envs(home)
            .stdin(copy(&slave)?)
            .stdout(copy(&slave)?)
            .stderr(Stdio::from(slave));
        // SAFETY: setsid and ioctl are async-signal-safe; descriptor 0 is
        // the terminal by then.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot start the shell: {e}"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
            after();
        });
        Ok(master)
    }

    /// A terminal's master side, read and written without blocking for
    /// long.
    #[derive(Debug)]
    pub struct Terminal(OwnedFd);

    impl Terminal {
        /// The terminal behind `fd`, from [`open`].
        pub fn new(fd: OwnedFd) -> IoResult<Terminal> {
            // SAFETY: a descriptor this owns.
            unsafe {
                let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
                if flags < 0
                    || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0
                {
                    return Err(Error::last_os_error());
                }
            }
            Ok(Terminal(fd))
        }

        /// Whether it is ready for `events` within `wait`.
        fn ready(&self, events: libc::c_short, wait: Duration) -> IoResult<bool> {
            let mut poll = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events,
                revents: 0,
            };
            let ms = wait.as_millis().min(60_000) as libc::c_int;
            // SAFETY: one valid pollfd.
            match unsafe { libc::poll(&mut poll, 1, ms) } {
                n if n > 0 => Ok(true),
                0 => Ok(false),
                _ => match Error::last_os_error() {
                    e if e.kind() == ErrorKind::Interrupted => Ok(false),
                    e => Err(e),
                },
            }
        }

        /// Reads what the shell wrote, waiting up to `wait` for it: `None`
        /// if it wrote nothing, 0 bytes once it has ended.
        pub fn read(&self, buf: &mut [u8], wait: Duration) -> IoResult<Option<usize>> {
            if !self.ready(libc::POLLIN, wait)? {
                return Ok(None);
            }
            // SAFETY: `buf` is valid for its length.
            let n = unsafe { libc::read(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                return Ok(Some(n as usize));
            }
            match Error::last_os_error() {
                // Every slave side is closed: the shell ended.
                e if e.raw_os_error() == Some(libc::EIO) => Ok(Some(0)),
                e if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => Ok(None),
                e => Err(e),
            }
        }

        /// Types `data`, for up to `wait`: a program that reads nothing
        /// stops taking it.
        pub fn write_all(&self, mut data: &[u8], wait: Duration) -> IoResult<()> {
            let until = Instant::now() + wait;
            while !data.is_empty() {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(ErrorKind::TimedOut.into());
                }
                if !self.ready(libc::POLLOUT, left)? {
                    continue;
                }
                // SAFETY: `data` is valid for its length.
                let n =
                    unsafe { libc::write(self.0.as_raw_fd(), data.as_ptr().cast(), data.len()) };
                if n >= 0 {
                    data = &data[n as usize..];
                    continue;
                }
                let e = Error::last_os_error();
                if !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
                    return Err(e);
                }
            }
            Ok(())
        }

        /// Changes its size; the program on it is told.
        pub fn resize(&self, cols: u16, rows: u16) -> IoResult<()> {
            let size = winsize(cols, rows);
            // SAFETY: TIOCSWINSZ reads the winsize given.
            match unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCSWINSZ, &size) } {
                0 => Ok(()),
                _ => Err(Error::last_os_error()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells() {
        let passwd =
            "daemon:x:1:1::/usr/sbin:/usr/sbin/nologin\nroot:x:0:0:root:/root:/usr/bin/zsh\n";
        assert_eq!(root_shell(passwd), ("/usr/bin/zsh".into(), "/root".into()));
        assert_eq!(root_shell(""), ("/bin/bash".into(), "/root".into()));
        assert_eq!(size(0, 9999), (2, 300));
    }

    #[test]
    fn a_shell_in_a_container() {
        let a = exec_args("web-1", false, "m").join(" ");
        assert!(a.starts_with("exec --interactive --tty "), "{a}");
        assert!(a.contains(" --env PARITAS_CONSOLE=m web-1 sh -c "), "{a}");
        let a = exec_args("web-1", true, "m").join(" ");
        assert!(a.contains(" --user 0 web-1 sh "), "{a}");
    }

    /// Only what carries the mark is hung up on.
    #[cfg(target_os = "linux")]
    #[test]
    fn hanging_up() {
        let sleep = |mark: &str| {
            std::process::Command::new("sleep")
                .arg("60")
                .env(MARK, mark)
                .spawn()
                .unwrap()
        };
        let own = format!("test-{}", std::process::id());
        let (mut one, mut other) = (sleep(&own), sleep(&format!("{own}-other")));
        // Its environment is its own once it has started.
        std::thread::sleep(std::time::Duration::from_millis(300));
        linux::hang_up(&own);
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(one.wait().unwrap().signal(), Some(libc::SIGHUP));
        assert!(other.try_wait().unwrap().is_none(), "the other goes on");
        other.kill().unwrap();
        other.wait().unwrap();
    }

    /// A shell on a terminal: it controls it, sees its size, takes what is
    /// typed, and its end is seen.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_shell_on_a_terminal() {
        use std::time::{Duration, Instant};
        let mut cmd = std::process::Command::new("sh");
        cmd.env("PS1", "");
        let t = Terminal::new(linux::start(cmd, 100, 30, || {}).unwrap()).unwrap();
        let wait = Duration::from_secs(5);
        let until = |what: &str| {
            let (start, mut seen, mut buf) = (Instant::now(), String::new(), [0u8; 4096]);
            while !seen.contains(what) && start.elapsed() < wait * 4 {
                match t.read(&mut buf, Duration::from_millis(200)).unwrap() {
                    Some(0) => break,
                    Some(n) => seen.push_str(&String::from_utf8_lossy(&buf[..n])),
                    None => {}
                }
            }
            assert!(seen.contains(what), "{what:?} not in {seen:?}");
        };
        t.write_all(
            b"stty size; echo m=$PARITAS_CONSOLE; tty > /dev/tty && echo ctl\n",
            wait,
        )
        .unwrap();
        until("30 100");
        until("ctl\r\n");
        t.resize(80, 24).unwrap();
        t.write_all(b"stty size\n", wait).unwrap();
        until("24 80");
        t.write_all(b"exit\n", wait).unwrap();
        let start = Instant::now();
        loop {
            if t.read(&mut [0u8; 4096], wait).unwrap() == Some(0) {
                break;
            }
            assert!(start.elapsed() < wait * 4, "its end is seen");
        }
    }
}
