//! The demo's console: a pretend shell that knows a few commands, with no
//! system behind it.

use crate::consoles::Terminal;
use std::collections::VecDeque;
use std::io;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const PROMPT: &str = "\x1b[1;32mroot@paritas\x1b[0m \x1b[1;34m~\x1b[0m # ";

const HELP: &str = "This is the demo: nothing here is a real system. Try

  paritas status   the array
  ls               this folder
  colors           the terminal's colours
  top              a full-screen program (q leaves it)
  clear, exit
";

const STATUS: &str = "Array 3f6c2a1e: \x1b[33mdegraded\x1b[0m, can survive 1 more disk failure

  disk 1     7.3 TiB   \x1b[32mactive\x1b[0m    71% used
  disk 2     7.3 TiB   \x1b[32mactive\x1b[0m    38% used
  disk 3     3.6 TiB   \x1b[31mmissing\x1b[0m   93% used
  disk 4     3.6 TiB   \x1b[32mactive\x1b[0m
  parity P   7.3 TiB   \x1b[32mactive\x1b[0m
  parity Q   7.3 TiB   \x1b[32mactive\x1b[0m
";

#[derive(Default)]
struct State {
    prompt: String,
    out: VecDeque<u8>,
    line: String,
    /// A full-screen program is shown.
    full: bool,
    cols: u16,
    rows: u16,
    ended: bool,
}

/// The demo's terminal.
pub struct DemoTerminal(Mutex<State>, Condvar);

impl DemoTerminal {
    /// A pretend shell, `cols` by `rows`.
    pub fn new(cols: u16, rows: u16) -> DemoTerminal {
        let hello = "Welcome to the Paritas demo's console. Type \x1b[1mhelp\x1b[0m.\n\n";
        DemoTerminal::with(PROMPT.into(), hello, cols, rows)
    }

    /// One in a container, with its own prompt.
    pub fn in_container(prompt: String, cols: u16, rows: u16) -> DemoTerminal {
        DemoTerminal::with(prompt, "", cols, rows)
    }

    fn with(prompt: String, hello: &str, cols: u16, rows: u16) -> DemoTerminal {
        let mut s = State {
            prompt,
            cols,
            rows,
            ..State::default()
        };
        s.say(hello);
        s.ask();
        DemoTerminal(Mutex::new(s), Condvar::new())
    }
}

impl State {
    fn say(&mut self, text: &str) {
        self.out.extend(text.replace('\n', "\r\n").into_bytes());
    }

    fn ask(&mut self) {
        let prompt = self.prompt.clone();
        self.say(&prompt);
    }

    fn full_screen(&mut self) {
        let (cols, rows) = (self.cols as usize, self.rows);
        let title = format!("{:<cols$}", " top - the demo's: press q to leave");
        self.say(&format!("\x1b[?1049h\x1b[2J\x1b[H\x1b[7m{title}\x1b[0m"));
        for (i, (name, cpu)) in [("paritas serve", 12), ("smbd", 7), ("paritas web", 1)]
            .into_iter()
            .enumerate()
        {
            let bar = "█".repeat(cpu);
            self.say(&format!(
                "\x1b[{};1H{:>5} {name:<16} \x1b[32m{bar}\x1b[0m {cpu}%",
                i + 3,
                400 + i
            ));
        }
        self.say(&format!("\x1b[{rows};1H{cols} by {rows}"));
        self.full = true;
    }

    fn command(&mut self, line: &str) {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [] => {}
            ["help"] => self.say(HELP),
            ["paritas", "status"] => self.say(STATUS),
            ["ls", ..] => self.say("\x1b[1;34mappdata\x1b[0m  \x1b[1;34mmedia\x1b[0m  notes.txt\n"),
            ["colors"] => {
                for base in [40, 100] {
                    let row: String = (0..8).map(|c| format!("\x1b[{}m   ", base + c)).collect();
                    self.say(&format!("{row}\x1b[0m\n"));
                }
                let ramp: String = (16..52).map(|c| format!("\x1b[48;5;{c}m ")).collect();
                self.say(&format!(
                    "{ramp}\x1b[0m\n\x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m \x1b[3mitalic\x1b[0m \
                     \x1b[4munderlined\x1b[0m \x1b[7mreversed\x1b[0m\n"
                ));
            }
            ["top"] => return self.full_screen(),
            ["clear"] => self.say("\x1b[H\x1b[2J"),
            ["exit"] => {
                self.ended = true;
                return;
            }
            ["echo", rest @ ..] => self.say(&format!("{}\n", rest.join(" "))),
            [other, ..] => self.say(&format!("demo: command not found: {other}\n")),
        }
        self.ask();
    }

    fn typed(&mut self, c: char) {
        if self.full {
            if c == 'q' || c == '\x03' {
                self.full = false;
                self.say("\x1b[?1049l");
                self.ask();
            }
            return;
        }
        match c {
            '\r' => {
                self.say("\n");
                let line = std::mem::take(&mut self.line);
                self.command(&line);
            }
            '\x7f' => {
                if self.line.pop().is_some() {
                    self.say("\x08 \x08");
                }
            }
            '\x03' => {
                self.line.clear();
                self.say("^C\n");
                self.ask();
            }
            '\x04' if self.line.is_empty() => self.ended = true,
            c if !c.is_control() && self.line.len() < 1000 => {
                self.line.push(c);
                self.say(&c.to_string());
            }
            _ => {}
        }
    }
}

impl Terminal for DemoTerminal {
    fn read(&self, buf: &mut [u8], wait: Duration) -> io::Result<Option<usize>> {
        let s = self.0.lock().unwrap();
        let (mut s, _) = self
            .1
            .wait_timeout_while(s, wait, |s| s.out.is_empty() && !s.ended)
            .unwrap();
        if s.out.is_empty() {
            return Ok(s.ended.then_some(0));
        }
        let n = s.out.len().min(buf.len());
        for (to, from) in buf.iter_mut().zip(s.out.drain(..n)) {
            *to = from;
        }
        Ok(Some(n))
    }

    fn write_all(&self, data: &[u8], _: Duration) -> io::Result<()> {
        let mut s = self.0.lock().unwrap();
        if s.ended {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        // Keys such as the arrows are not known here.
        let text = String::from_utf8_lossy(data);
        if !text.starts_with('\x1b') {
            text.chars().for_each(|c| s.typed(c));
        }
        self.1.notify_all();
        Ok(())
    }

    fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let mut s = self.0.lock().unwrap();
        (s.cols, s.rows) = (cols, rows);
        if s.full {
            s.full_screen();
        }
        self.1.notify_all();
        Ok(())
    }
}
