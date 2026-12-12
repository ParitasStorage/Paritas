//! The Paritas web interface: a small HTTP server showing a running array's
//! state, as the control socket of `paritas serve` reports it, and, once
//! logged in, replacing a missing disk and stopping the array.
//!
//! It runs as its own process (`paritas web`), so a fault in it cannot take
//! the array down.
//!
//! # Security
//!
//! - It listens on localhost by default. There, every request must name
//!   localhost as its `Host`, so that a web page elsewhere cannot reach it
//!   by pointing its own host name at 127.0.0.1 (DNS rebinding).
//! - Logging in is possible only on localhost (reached directly or through
//!   an SSH tunnel) until HTTPS is supported, so the password never crosses
//!   the network in clear. Listening elsewhere, the page is read-only.
//! - Sessions live in a cookie that scripts cannot read (`HttpOnly`) and
//!   other sites cannot send (`SameSite=Strict`). Every request that changes
//!   something must also carry the session's CSRF token in the
//!   `X-Paritas-CSRF` header, be JSON, and come from this page's origin.
//! - Disks are never forced from the web: only blank disks, or a member's
//!   own disk, can replace it.
//!
//! # Routes
//!
//! | Route | Answer |
//! | --- | --- |
//! | `GET /`, `/app.js`, `/style.css`, `/icon.svg` | The page and its assets, built into the binary. |
//! | `GET /api/status` | `{"running":true,"status":{…}}` (an [`ArrayStatus`]) or `{"running":false}`. |
//! | `GET /api/session` | `{"logged_in":…,"csrf":…,"password_set":…,"login_allowed":…,"demo":…}` |
//! | `POST /api/login` | `{"password":"…"}`: logs in, setting the session cookie. |
//! | `POST /api/logout` | Ends the session. |
//! | `GET /api/disks` | The disks not in the array ([`DiskInfo`]). Logged in. |
//! | `POST /api/replace` | `{"member":"disk3","disk":"/dev/sdg"}`. Logged in. |
//! | `POST /api/stop` | Stops the array. Logged in. |
//! | `POST /api/detach` | `{"disk":"/dev/sde"}`: spins a disk not in the array down and detaches it, for hot-swapping. Logged in. |
//! | `POST /api/rescan` | Looks for disks put in since. Logged in. |
//!
//! Errors are a status code and `{"error":"…"}`.
//!
//! [`ArrayStatus`]: paritasd::control::ArrayStatus
//! [`DiskInfo`]: paritasd::control::DiskInfo

use serde_json::{Value, json};
use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub mod auth;
pub mod backend;
pub mod demo;

use auth::{Auth, Login};
pub use backend::{Backend, SocketBackend, StatusResult};

const INDEX: &str = include_str!("../assets/index.html");
const APP_JS: &str = include_str!("../assets/app.js");
const STYLE: &str = include_str!("../assets/style.css");
const ICON: &str = include_str!("../assets/icon.svg");

/// The session cookie's name.
const COOKIE: &str = "paritas_session";

/// The header carrying the CSRF token.
const CSRF_HEADER: &str = "X-Paritas-CSRF";

/// Largest request body accepted.
const MAX_BODY: u64 = 16 << 10;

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

/// A request, as far as [`App::respond`] needs it.
#[derive(Debug, Default)]
pub struct HttpRequest<'a> {
    /// `GET`, `POST`, …
    pub method: &'a str,
    /// The path and query.
    pub url: &'a str,
    /// The `Host` header.
    pub host: Option<&'a str>,
    /// The `Origin` header.
    pub origin: Option<&'a str>,
    /// The `Content-Type` header.
    pub content_type: Option<&'a str>,
    /// The `Cookie` header.
    pub cookie: Option<&'a str>,
    /// The CSRF header.
    pub csrf: Option<&'a str>,
    /// The body.
    pub body: &'a [u8],
    /// Who sent it, for the log.
    pub remote: Option<SocketAddr>,
}

/// An answer, before it is sent.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    /// HTTP status code.
    pub status: u16,
    /// Its `Content-Type`.
    pub content_type: &'static str,
    /// Its body.
    pub body: Vec<u8>,
    /// A `Set-Cookie` header, if any.
    pub set_cookie: Option<String>,
}

impl Reply {
    fn new(status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Reply {
        Reply {
            status,
            content_type,
            body: body.into(),
            set_cookie: None,
        }
    }

    fn json(status: u16, value: Value) -> Reply {
        Reply::new(status, "application/json", value.to_string())
    }

    fn error(status: u16, why: &str) -> Reply {
        Reply::json(status, json!({ "error": why }))
    }

    fn done(result: Result<String, String>) -> Reply {
        match result {
            Ok(message) => Reply::json(200, json!({ "done": message })),
            Err(why) => Reply::error(409, &why),
        }
    }

    fn with_cookie(mut self, cookie: String) -> Reply {
        self.set_cookie = Some(cookie);
        self
    }
}

/// Whether a `Host` header names this machine's loopback interface.
fn is_local_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "::1"
}

/// The session token in a `Cookie` header.
fn session_cookie(cookie: &str) -> Option<&str> {
    cookie
        .split(';')
        .filter_map(|c| c.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value)
        .filter(|v| !v.is_empty())
}

fn cookie(value: &str, max_age: u64) -> String {
    format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}")
}

fn log(req: &HttpRequest, what: &str) {
    let from = req
        .remote
        .map_or_else(String::new, |a| format!(" from {}", a.ip()));
    eprintln!("paritas web: {what}{from}");
}

/// The web interface's logic, apart from HTTP itself.
pub struct App<'a> {
    backend: &'a dyn Backend,
    auth: Auth,
    /// Listening on loopback: check `Host`, and allow logging in.
    local: bool,
    demo: bool,
}

impl<'a> App<'a> {
    /// The interface for `backend`, with logins checked by `auth`. `local`
    /// says the server listens on loopback only.
    pub fn new(backend: &'a dyn Backend, auth: Auth, local: bool, demo: bool) -> App<'a> {
        App {
            backend,
            auth,
            local,
            demo,
        }
    }

    /// Answers one request.
    pub fn respond(&self, req: &HttpRequest) -> Reply {
        if self.local && !req.host.is_some_and(is_local_host) {
            return Reply::error(403, "use http://localhost/ to reach this page");
        }
        let path = req.url.split(['?', '#']).next().unwrap_or("");
        match req.method {
            "GET" | "HEAD" => self.get(path, req),
            "POST" => match self.check_post(req) {
                Err(reply) => reply,
                Ok(body) => self.post(path, req, &body),
            },
            _ => Reply::error(405, "use GET or POST"),
        }
    }

    fn get(&self, path: &str, req: &HttpRequest) -> Reply {
        match path {
            "/" | "/index.html" => Reply::new(200, "text/html; charset=utf-8", INDEX),
            "/app.js" => Reply::new(200, "text/javascript; charset=utf-8", APP_JS),
            "/style.css" => Reply::new(200, "text/css; charset=utf-8", STYLE),
            "/icon.svg" => Reply::new(200, "image/svg+xml", ICON),
            "/api/status" => match self.backend.status() {
                Ok(Some(s)) => Reply::json(200, json!({ "running": true, "status": s })),
                Ok(None) => Reply::json(200, json!({ "running": false })),
                Err(why) => Reply::error(502, &why),
            },
            "/api/session" => self.session_info(req),
            "/api/disks" => match self.logged_in(req) {
                None => Reply::error(401, "log in first"),
                Some(_) => match self.backend.disks() {
                    Ok(disks) => Reply::json(200, json!({ "disks": disks })),
                    Err(why) => Reply::error(502, &why),
                },
            },
            "/api/login" | "/api/logout" | "/api/replace" | "/api/stop" | "/api/detach"
            | "/api/rescan" => Reply::error(405, "use POST"),
            _ => Reply::error(404, "not found"),
        }
    }

    /// The CSRF token of the request's session, if it has a live one.
    fn logged_in(&self, req: &HttpRequest) -> Option<String> {
        if !self.local {
            return None;
        }
        self.auth.session(req.cookie.and_then(session_cookie)?)
    }

    fn session_info(&self, req: &HttpRequest) -> Reply {
        let password_set = match self.auth.password_set() {
            Ok(set) => set,
            Err(why) => return Reply::error(500, &why),
        };
        let csrf = self.logged_in(req);
        Reply::json(
            200,
            json!({
                "logged_in": csrf.is_some(),
                "csrf": csrf,
                "password_set": password_set,
                "login_allowed": self.local,
                "demo": self.demo,
            }),
        )
    }

    /// Checks what every POST needs: this page's origin and JSON. Returns
    /// the parsed body.
    fn check_post(&self, req: &HttpRequest) -> Result<Value, Reply> {
        if let Some(origin) = req.origin {
            let expected = req.host.map(|h| format!("http://{h}"));
            if expected.as_deref() != Some(origin) {
                return Err(Reply::error(403, "request from another site refused"));
            }
        }
        let json = req
            .content_type
            .is_some_and(|t| t.split(';').next().unwrap_or("").trim() == "application/json");
        if !json {
            return Err(Reply::error(415, "send JSON"));
        }
        if req.body.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(req.body).map_err(|e| Reply::error(400, &format!("bad JSON: {e}")))
    }

    fn post(&self, path: &str, req: &HttpRequest, body: &Value) -> Reply {
        if path == "/api/login" {
            return self.login(req, body);
        }
        if !matches!(
            path,
            "/api/logout" | "/api/replace" | "/api/stop" | "/api/detach" | "/api/rescan"
        ) {
            return Reply::error(404, "not found");
        }
        let Some(csrf) = self.logged_in(req) else {
            return Reply::error(401, "log in first");
        };
        if !req.csrf.is_some_and(|t| auth::same(t, &csrf)) {
            return Reply::error(403, "missing or wrong CSRF token; reload the page");
        }
        match path {
            "/api/logout" => {
                if let Some(s) = req.cookie.and_then(session_cookie) {
                    self.auth.logout(s);
                }
                Reply::json(200, json!({ "done": "logged out" })).with_cookie(cookie("", 0))
            }
            "/api/replace" => {
                let (Some(member), Some(disk)) = (body["member"].as_str(), body["disk"].as_str())
                else {
                    return Reply::error(400, "give member and disk");
                };
                log(req, &format!("replace {member} with {disk}"));
                Reply::done(self.backend.replace(member, Path::new(disk)))
            }
            "/api/stop" => {
                log(req, "stop the array");
                Reply::done(self.backend.stop())
            }
            "/api/detach" => {
                let Some(disk) = body["disk"].as_str() else {
                    return Reply::error(400, "give disk");
                };
                log(req, &format!("spin down and detach {disk}"));
                Reply::done(self.backend.detach(Path::new(disk)))
            }
            "/api/rescan" => Reply::done(self.backend.rescan()),
            _ => unreachable!("checked above"),
        }
    }

    fn login(&self, req: &HttpRequest, body: &Value) -> Reply {
        if !self.local {
            return Reply::error(
                403,
                "logging in is only possible on localhost until HTTPS is supported",
            );
        }
        let Some(password) = body["password"].as_str() else {
            return Reply::error(400, "give the password");
        };
        match self.auth.login(password) {
            Ok(Login::Ok { session, csrf }) => {
                log(req, "logged in");
                Reply::json(200, json!({ "logged_in": true, "csrf": csrf }))
                    .with_cookie(cookie(&session, 12 * 60 * 60))
            }
            Ok(Login::Wrong) => {
                log(req, "failed login");
                Reply::error(401, "wrong password")
            }
            Ok(Login::TooMany) => {
                log(req, "login refused: too many failures");
                Reply::error(429, "too many failed attempts; wait a minute")
            }
            Ok(Login::NoPassword) => Reply::error(
                403,
                "no password is set; set one with `paritas web-password`",
            ),
            Err(why) => Reply::error(500, &why),
        }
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
    pub fn run(&self, threads: usize, stop: &AtomicBool, app: &App) {
        thread::scope(|s| {
            for _ in 0..threads.max(1) {
                s.spawn(|| {
                    while !stop.load(Ordering::SeqCst) {
                        match self.server.recv_timeout(Duration::from_millis(200)) {
                            Ok(Some(request)) => answer(request, app),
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

fn answer(mut request: tiny_http::Request, app: &App) {
    let find = |name: &'static str| {
        request
            .headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str().to_owned())
    };
    let (host, origin, content_type, cookie, csrf) = (
        find("Host"),
        find("Origin"),
        find("Content-Type"),
        find("Cookie"),
        find(CSRF_HEADER),
    );
    let too_big = request.body_length().is_some_and(|n| n as u64 > MAX_BODY);
    let mut body = Vec::new();
    let read = request
        .as_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut body);
    let method = request.method().as_str().to_owned();
    let url = request.url().to_owned();
    let reply = if too_big || body.len() as u64 > MAX_BODY {
        Reply::error(413, "request too large")
    } else if let Err(e) = read {
        Reply::error(400, &format!("cannot read the request: {e}"))
    } else {
        app.respond(&HttpRequest {
            method: &method,
            url: &url,
            host: host.as_deref(),
            origin: origin.as_deref(),
            content_type: content_type.as_deref(),
            cookie: cookie.as_deref(),
            csrf: csrf.as_deref(),
            body: &body,
            remote: request.remote_addr().copied(),
        })
    };
    let mut response = tiny_http::Response::from_data(reply.body)
        .with_status_code(reply.status)
        .with_header(header("Content-Type", reply.content_type))
        .with_header(header("Cache-Control", "no-store"));
    for (name, value) in SECURITY_HEADERS {
        response.add_header(header(name, value));
    }
    if let Some(c) = &reply.set_cookie {
        response.add_header(header("Set-Cookie", c));
    }
    if reply.status == 405 {
        response.add_header(header("Allow", "GET, HEAD, POST"));
    }
    // A client that hangs up early is not our problem.
    let _ = request.respond(response);
}

#[cfg(test)]
mod tests;
