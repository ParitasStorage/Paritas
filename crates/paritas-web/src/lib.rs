//! The Paritas web interface: a small HTTP server showing a running array's
//! state, as the control socket of `paritas serve` reports it.
//!
//! It runs as its own process (`paritas web`), so a fault in it cannot take
//! the array down. It is read-only for now and has no login, so it listens
//! on localhost unless told otherwise.
//!
//! Routes:
//!
//! | Route | Answer |
//! | --- | --- |
//! | `GET /` | The page. |
//! | `GET /app.js`, `/style.css`, `/icon.svg` | Its assets, built into the binary. |
//! | `GET /api/status` | `{"running":true,"status":{…}}` (an [`ArrayStatus`]), `{"running":false}`, or status 502 and `{"error":"…"}`. |

use paritasd::control::ArrayStatus;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub mod demo;

/// The array's state: `None` if it is not being served.
pub type StatusResult = Result<Option<ArrayStatus>, String>;

const INDEX: &str = include_str!("../assets/index.html");
const APP_JS: &str = include_str!("../assets/app.js");
const STYLE: &str = include_str!("../assets/style.css");
const ICON: &str = include_str!("../assets/icon.svg");

/// Headers sent with every answer.
const SECURITY_HEADERS: [(&str, &str); 4] = [
    (
        "Content-Security-Policy",
        "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("X-Frame-Options", "DENY"),
    ("Referrer-Policy", "no-referrer"),
];

/// An answer, before it is sent.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    /// HTTP status code.
    pub status: u16,
    /// Its `Content-Type`.
    pub content_type: &'static str,
    /// Its body.
    pub body: Vec<u8>,
}

impl Reply {
    fn new(status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Reply {
        Reply {
            status,
            content_type,
            body: body.into(),
        }
    }

    fn json(status: u16, value: serde_json::Value) -> Reply {
        Reply::new(status, "application/json", value.to_string())
    }

    fn error(status: u16, why: &str) -> Reply {
        Reply::json(status, serde_json::json!({ "error": why }))
    }
}

/// Whether a `Host` header names this machine's loopback interface. Checked
/// when listening on loopback, so that a web page elsewhere cannot read the
/// array's state by pointing its own host name at 127.0.0.1 (DNS rebinding).
fn is_local_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "::1"
}

/// Answers one request. `local_only` turns on the `Host` check.
pub fn respond(
    method: &str,
    url: &str,
    host: Option<&str>,
    local_only: bool,
    status: &dyn Fn() -> StatusResult,
) -> Reply {
    if local_only && !host.is_some_and(is_local_host) {
        return Reply::error(403, "use http://localhost/ to reach this page");
    }
    if method != "GET" && method != "HEAD" {
        return Reply::error(405, "this interface is read-only");
    }
    let path = url.split(['?', '#']).next().unwrap_or("");
    match path {
        "/" | "/index.html" => Reply::new(200, "text/html; charset=utf-8", INDEX),
        "/app.js" => Reply::new(200, "text/javascript; charset=utf-8", APP_JS),
        "/style.css" => Reply::new(200, "text/css; charset=utf-8", STYLE),
        "/icon.svg" => Reply::new(200, "image/svg+xml", ICON),
        "/api/status" => match status() {
            Ok(Some(s)) => Reply::json(200, serde_json::json!({ "running": true, "status": s })),
            Ok(None) => Reply::json(200, serde_json::json!({ "running": false })),
            Err(why) => Reply::error(502, &why),
        },
        _ => Reply::error(404, "not found"),
    }
}

/// The state, from the control socket at `path`.
pub fn socket_status(path: &std::path::Path) -> StatusResult {
    #[cfg(unix)]
    {
        use paritasd::control::{ClientError, Request, Response, request};
        match request(path, &Request::Status) {
            Ok(Response::Status(s)) => Ok(Some(s)),
            Ok(Response::Error(why)) => Err(why),
            Ok(other) => Err(format!("unexpected answer from paritas serve: {other:?}")),
            Err(ClientError::NotRunning) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err("reading the array's state needs Linux; try --demo".into())
    }
}

/// A listening web server.
pub struct Web {
    server: tiny_http::Server,
    addr: SocketAddr,
}

impl Web {
    /// Listens on `addr` (port 0 picks a free port).
    pub fn bind(addr: SocketAddr) -> io::Result<Web> {
        let server = tiny_http::Server::http(addr).map_err(io::Error::other)?;
        let addr = server.server_addr().to_ip().unwrap_or(addr);
        Ok(Web { server, addr })
    }

    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Answers requests on `threads` threads until `stop` is set.
    pub fn run(
        &self,
        threads: usize,
        stop: &AtomicBool,
        status: &(dyn Fn() -> StatusResult + Sync),
    ) {
        let local_only = self.addr.ip().is_loopback();
        thread::scope(|s| {
            for _ in 0..threads.max(1) {
                s.spawn(|| {
                    while !stop.load(Ordering::SeqCst) {
                        match self.server.recv_timeout(Duration::from_millis(200)) {
                            Ok(Some(request)) => answer(request, local_only, status),
                            Ok(None) => {}
                            Err(e) => {
                                eprintln!("paritas web: {e}");
                                thread::sleep(Duration::from_millis(200));
                            }
                        }
                    }
                });
            }
        });
    }
}

fn header(name: &str, value: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn answer(request: tiny_http::Request, local_only: bool, status: &dyn Fn() -> StatusResult) {
    let host = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Host"))
        .map(|h| h.value.as_str().to_owned());
    let reply = respond(
        request.method().as_str(),
        request.url(),
        host.as_deref(),
        local_only,
        status,
    );
    let mut response = tiny_http::Response::from_data(reply.body)
        .with_status_code(reply.status)
        .with_header(header("Content-Type", reply.content_type))
        .with_header(header("Cache-Control", "no-store"));
    for (name, value) in SECURITY_HEADERS {
        response.add_header(header(name, value));
    }
    if reply.status == 405 {
        response.add_header(header("Allow", "GET, HEAD"));
    }
    // A client that hangs up early is not our problem.
    let _ = request.respond(response);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn running() -> StatusResult {
        Ok(Some(demo::status(Duration::from_secs(30))))
    }

    fn get(url: &str, status: &dyn Fn() -> StatusResult) -> Reply {
        respond("GET", url, Some("localhost:8080"), true, status)
    }

    #[test]
    fn routes() {
        let page = get("/", &running);
        assert_eq!(page.status, 200);
        assert!(String::from_utf8(page.body).unwrap().contains("app.js"));
        assert_eq!(
            get("/app.js?v=1", &running).content_type,
            "text/javascript; charset=utf-8"
        );
        assert_eq!(get("/style.css", &running).status, 200);
        assert_eq!(get("/icon.svg", &running).status, 200);
        assert_eq!(get("/nope", &running).status, 404);
        assert_eq!(get("/../Cargo.toml", &running).status, 404);
        let post = respond("POST", "/api/status", Some("localhost"), true, &running);
        assert_eq!(post.status, 405);
        assert_eq!(
            respond("HEAD", "/", Some("localhost"), true, &running).status,
            200
        );
    }

    #[test]
    fn status_api() {
        let json = |r: Reply| -> serde_json::Value { serde_json::from_slice(&r.body).unwrap() };
        let on = get("/api/status", &running);
        assert_eq!(on.status, 200);
        let on = json(on);
        assert_eq!(on["running"], true);
        assert!(on["status"]["members"].as_array().unwrap().len() >= 3);
        let off = json(get("/api/status", &|| Ok(None)));
        assert_eq!(off, serde_json::json!({ "running": false }));
        let broken = get("/api/status", &|| Err("permission denied".into()));
        assert_eq!(broken.status, 502);
        assert_eq!(json(broken)["error"], "permission denied");
    }

    #[test]
    fn host_check() {
        for ok in [
            "localhost",
            "LOCALHOST:8080",
            "127.0.0.1:80",
            "[::1]:8080",
            "[::1]",
        ] {
            assert!(is_local_host(ok), "{ok}");
        }
        for bad in ["evil.example", "localhost.evil.example", "127.0.0.2", ""] {
            assert!(!is_local_host(bad), "{bad}");
        }
        assert_eq!(
            respond("GET", "/", Some("evil.example"), true, &running).status,
            403
        );
        assert_eq!(respond("GET", "/", None, true, &running).status, 403);
        // Listening on the network, any host name is accepted.
        assert_eq!(
            respond("GET", "/", Some("nas.lan"), false, &running).status,
            200
        );
    }

    fn raw_get(addr: SocketAddr, path: &str, host: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn over_http() {
        let web = Web::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = web.addr();
        assert_ne!(addr.port(), 0);
        let stop = AtomicBool::new(false);
        thread::scope(|s| {
            s.spawn(|| web.run(2, &stop, &running));
            let answer = raw_get(addr, "/api/status", "localhost");
            assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
            assert!(answer.contains("Content-Security-Policy: default-src 'self'"));
            assert!(answer.contains("Cache-Control: no-store"));
            assert!(answer.contains(r#""running":true"#));
            let refused = raw_get(addr, "/", "attacker.example");
            assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
            stop.store(true, Ordering::SeqCst);
        });
    }
}
