//! Fetching large files from the internet, however slow the connection: a
//! download is given up only when nothing comes any more.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

/// How long nothing may come before a download is given up.
const STALL: Duration = Duration::from_secs(30);

/// A client for downloads. Its limits are on each wait, never on the whole:
/// a gigabyte may take hours.
pub fn agent() -> ureq::Agent {
    agent_with(STALL)
}

fn agent_with(stall: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(stall))
        .build()
        .into()
}

/// Fetches `url`, of at most `limit` bytes, to `to`. `go_on` is told the
/// bytes that came and, if known, the total, and says whether to go on.
pub fn to_file(
    url: &str,
    to: &Path,
    limit: u64,
    go_on: &dyn Fn(u64, u64) -> bool,
) -> Result<(), String> {
    to_file_with(&agent(), url, to, limit, go_on)
}

fn to_file_with(
    agent: &ureq::Agent,
    url: &str,
    to: &Path,
    limit: u64,
    go_on: &dyn Fn(u64, u64) -> bool,
) -> Result<(), String> {
    let mut resp = agent
        .get(url)
        .header("User-Agent", "Paritas")
        .call()
        .map_err(|e| format!("cannot download {url}: {e}"))?;
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let fail = |e: std::io::Error| format!("{}: {e}", to.display());
    let mut file = std::fs::File::create(to).map_err(fail)?;
    let mut body = resp.body_mut().with_config().limit(limit).reader();
    let mut buf = vec![0; 1 << 20];
    let mut done = 0;
    loop {
        if !go_on(done, total) {
            return Err("the download was stopped".into());
        }
        let n = body
            .read(&mut buf)
            .map_err(|e| format!("downloading {url}: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(fail)?;
        done += n as u64;
    }
    if total > 0 && done != total {
        return Err(format!("downloading {url}: {done} bytes came of {total}"));
    }
    file.sync_all().map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Answers one request with `parts` bytes, one every `pause`, then
    /// falls silent, or ends if `ends`.
    fn slow(parts: usize, pause: Duration, ends: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut asked = [0; 4096];
            let _ = c.read(&mut asked);
            let length = if ends { parts } else { parts + 1 };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
            c.write_all(head.as_bytes()).unwrap();
            for _ in 0..parts {
                std::thread::sleep(pause);
                if c.write_all(b"x").is_err() {
                    return;
                }
            }
            if !ends {
                std::thread::sleep(Duration::from_secs(20));
            }
        });
        url
    }

    #[test]
    fn slow_is_not_stalled() {
        let dir = std::env::temp_dir().join(format!("paritas-download-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("file");
        let agent = agent_with(Duration::from_secs(1));
        // Longer in all than it may be silent.
        let url = slow(20, Duration::from_millis(100), true);
        to_file_with(&agent, &url, &file, 100, &|_, _| true).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), [b'x'; 20]);

        let url = slow(3, Duration::from_millis(10), false);
        let e = to_file_with(&agent, &url, &file, 100, &|_, _| true).unwrap_err();
        assert!(e.contains("downloading"), "{e}");

        let url = slow(3, Duration::from_millis(10), true);
        let e = to_file_with(&agent, &url, &file, 100, &|done, _| done == 0).unwrap_err();
        assert!(e.contains("stopped"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
