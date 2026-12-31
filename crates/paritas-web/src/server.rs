//! HTTP and HTTPS for the web interface (hyper on tokio). Requests are
//! answered by [`App::respond`] on tokio's blocking threads, since it talks
//! to the control socket and hashes passwords.

use crate::consoles::Next;
use crate::{
    App, CONSOLE_AT_HEADER, CONSOLE_OUTPUT_PATH, FILE_UPLOAD_PATH, HttpRequest, MAX_BODY,
    MAX_STICK_UPLOAD, MAX_UPLOAD, Reply, SECURITY_HEADERS, STICK_UPLOAD_PATH, UPLOAD_PATH,
};
use bytes::Bytes;
use http_body_util::channel::Channel;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Incoming;
use hyper::header::{CONTENT_LENGTH, HOST};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;

/// How long a client has to finish the TLS handshake, or to send a
/// request's headers.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a client has to send the body of an ordinary request, which is
/// small.
const BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// The connections one address may have open at a time, and all together:
/// more are closed at once. A browser has a handful; whoever holds many
/// open would keep others out.
const MAX_FROM_ONE: usize = 64;
const MAX_CONNECTIONS: usize = 512;

/// Threads for requests and for files sent and received, each of which holds
/// one for as long as it takes: a few slow downloads must not hold up the
/// page.
const THREADS: usize = 128;

/// The connections open, by address.
#[derive(Clone, Default)]
struct Open(Arc<Mutex<HashMap<IpAddr, usize>>>);

/// One of them, for as long as it is kept.
struct Slot(Open, IpAddr);

impl Open {
    /// Takes one more from `ip`, if there may be.
    fn take(&self, ip: IpAddr) -> Option<Slot> {
        let ip = ip.to_canonical();
        let mut open = self.0.lock().unwrap();
        if open.values().sum::<usize>() >= MAX_CONNECTIONS {
            return None;
        }
        let from = open.entry(ip).or_default();
        if *from >= MAX_FROM_ONE {
            return None;
        }
        *from += 1;
        drop(open);
        Some(Slot(self.clone(), ip))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = self.0.0.lock().unwrap();
        if let Some(n) = open.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.1);
            }
        }
    }
}

/// The first byte of a TLS handshake.
const TLS_HANDSHAKE: u8 = 0x16;

/// An answer's body: whole, or a file sent as it is read.
type Body = BoxBody<Bytes, io::Error>;

/// How much of a file is read at a time to send it.
const STREAM_CHUNK: usize = 256 << 10;

/// A listening web server.
pub struct Web {
    listener: std::net::TcpListener,
    addr: SocketAddr,
    tls: Option<Arc<rustls::ServerConfig>>,
    certs: Option<Arc<crate::certs::Certs>>,
    redirect: Option<std::net::TcpListener>,
}

impl Web {
    /// Listens on `addr` (port 0 picks a free port), with HTTPS if `tls`
    /// is given.
    pub fn bind(addr: SocketAddr, tls: Option<Arc<rustls::ServerConfig>>) -> io::Result<Web> {
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        Ok(Web {
            listener,
            addr,
            tls,
            certs: None,
            redirect: None,
        })
    }

    /// Looks now and then whether the administrator's own certificate
    /// changed.
    pub fn watch(&mut self, certs: Arc<crate::certs::Certs>) {
        self.certs = Some(certs);
    }

    /// Also listens on `addr` for plain HTTP, answering every request with
    /// a redirect to the same page over HTTPS (on this server's port).
    /// Returns where it listens. Only with HTTPS.
    pub fn redirect_from(&mut self, addr: SocketAddr) -> io::Result<SocketAddr> {
        if self.tls.is_none() {
            return Err(io::Error::other("a redirect to HTTPS needs HTTPS"));
        }
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let bound = listener.local_addr()?;
        self.redirect = Some(listener);
        Ok(bound)
    }

    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Answers requests until `stop` is set.
    pub fn run(self, app: Arc<App<'static>>, stop: &AtomicBool) -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(THREADS)
            .enable_all()
            .build()?;
        let acceptor = self.tls.map(TlsAcceptor::from);
        let https_port = self.addr.port();
        let result = runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(self.listener)?;
            let redirect = match self.redirect {
                Some(l) => Some(tokio::net::TcpListener::from_std(l)?),
                None => None,
            };
            let open = Open::default();
            let mut tick = tokio::time::interval(Duration::from_millis(200));
            let mut reap = tokio::time::interval(Duration::from_secs(2));
            while !stop.load(Ordering::SeqCst) {
                tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok((stream, remote)) => {
                            if let Some(slot) = open.take(remote.ip()) {
                                let answer = connection(stream, remote, acceptor.clone(), app.clone());
                                tokio::spawn(async move {
                                    let _slot = slot;
                                    answer.await;
                                });
                            }
                        }
                        Err(e) => {
                            eprintln!("paritas web: {e}");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    },
                    accepted = accept(redirect.as_ref()) => {
                        if let Ok((stream, remote)) = accepted {
                            if let Some(slot) = open.take(remote.ip()) {
                                tokio::spawn(async move {
                                    let _slot = slot;
                                    redirect_connection(stream, https_port).await;
                                });
                            }
                        }
                    }
                    _ = tick.tick() => {}
                    _ = reap.tick() => {
                        app.reap_consoles();
                        if let Some(certs) = &self.certs {
                            certs.refresh();
                        }
                    }
                }
            }
            Ok(())
        });
        runtime.shutdown_timeout(Duration::from_secs(2));
        result
    }
}

/// Accepts from the listener if there is one; otherwise waits forever.
async fn accept(listener: Option<&tokio::net::TcpListener>) -> io::Result<(TcpStream, SocketAddr)> {
    match listener {
        Some(l) => l.accept().await,
        None => std::future::pending().await,
    }
}

/// A connection to the plain HTTP port: every request is sent to HTTPS.
async fn redirect_connection(stream: TcpStream, https_port: u16) {
    let service = service_fn(move |req| redirect_to_port(req, https_port));
    let _ = builder()
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

/// The host part of a `Host` header, without its port: `example.com`,
/// `192.168.1.10`, `[fe80::1]`.
fn host_only(host: &str) -> &str {
    if host.starts_with('[') {
        return host.find(']').map_or(host, |end| &host[..=end]);
    }
    match host.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => {
            name
        }
        _ => host,
    }
}

/// Where a plain HTTP request for `path` on `host` goes over HTTPS on
/// `https_port`.
fn https_location(host: &str, path: &str, https_port: u16) -> String {
    let host = host_only(host);
    if https_port == 443 {
        format!("https://{host}{path}")
    } else {
        format!("https://{host}:{https_port}{path}")
    }
}

async fn redirect_to_port(
    req: Request<Incoming>,
    https_port: u16,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let host = req.headers().get(HOST).and_then(|h| h.to_str().ok());
    let path = req.uri().path_and_query().map_or("/", |p| p.as_str());
    Ok(redirect(host.map(|h| https_location(h, path, https_port))))
}

fn redirect(location: Option<String>) -> Response<Full<Bytes>> {
    let reply = match location {
        Some(location) => Response::builder()
            .status(308)
            .header("Location", location)
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from("This page is served over HTTPS.\n"))),
        None => Response::builder()
            .status(400)
            .body(Full::new(Bytes::from("Use https://\n"))),
    };
    reply.expect("valid response")
}

fn builder() -> http1::Builder {
    let mut b = http1::Builder::new();
    b.timer(TokioTimer::new())
        .header_read_timeout(CLIENT_TIMEOUT)
        .max_buf_size(64 << 10);
    b
}

async fn connection(
    stream: TcpStream,
    remote: SocketAddr,
    acceptor: Option<TlsAcceptor>,
    app: Arc<App<'static>>,
) {
    let _ = stream.set_nodelay(true);
    let Some(acceptor) = acceptor else {
        let service = service_fn(move |req| handle(req, remote, app.clone()));
        let _ = builder()
            .serve_connection(TokioIo::new(stream), service)
            .await;
        return;
    };
    // Plain HTTP sent to the HTTPS port gets a redirect to HTTPS.
    let mut first = [0u8; 1];
    match tokio::time::timeout(CLIENT_TIMEOUT, stream.peek(&mut first)).await {
        Ok(Ok(1)) if first[0] != TLS_HANDSHAKE => {
            let service = service_fn(redirect_to_https);
            let _ = builder()
                .keep_alive(false)
                .serve_connection(TokioIo::new(stream), service)
                .await;
            return;
        }
        Ok(Ok(1)) => {}
        _ => return,
    }
    let Ok(Ok(tls)) = tokio::time::timeout(CLIENT_TIMEOUT, acceptor.accept(stream)).await else {
        return;
    };
    let service = service_fn(move |req| handle(req, remote, app.clone()));
    let _ = builder().serve_connection(TokioIo::new(tls), service).await;
}

async fn redirect_to_https(req: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    // Sent to the HTTPS port itself: the host names that port already.
    let host = req.headers().get(HOST).and_then(|h| h.to_str().ok());
    let path = req.uri().path_and_query().map_or("/", |p| p.as_str());
    Ok(redirect(host.map(|host| format!("https://{host}{path}"))))
}

async fn handle(
    req: Request<Incoming>,
    remote: SocketAddr,
    app: Arc<App<'static>>,
) -> Result<Response<Body>, Infallible> {
    let (parts, body) = req.into_parts();
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let declared = header(CONTENT_LENGTH.as_str()).and_then(|n| n.parse::<u64>().ok());
    if parts.method == hyper::Method::POST && parts.uri.path() == UPLOAD_PATH {
        let hsts = app.hsts;
        return Ok(response(
            upload(&parts, body, declared, remote, app).await,
            hsts,
        ));
    }
    if parts.method == hyper::Method::POST && parts.uri.path() == FILE_UPLOAD_PATH {
        let hsts = app.hsts;
        return Ok(response(
            file_upload(&parts, body, declared, remote, app).await,
            hsts,
        ));
    }
    if parts.method == hyper::Method::POST && parts.uri.path() == STICK_UPLOAD_PATH {
        let hsts = app.hsts;
        return Ok(response(
            stick_upload(&parts, body, declared, remote, app).await,
            hsts,
        ));
    }
    if parts.method == hyper::Method::GET && parts.uri.path() == CONSOLE_OUTPUT_PATH {
        return Ok(console_output(&parts, remote, &app));
    }
    let hsts = app.hsts;
    let declared_too_big = declared.is_some_and(|n| n > MAX_BODY);
    let reply = if declared_too_big {
        Reply::error(413, "request too large")
    } else {
        let read = Limited::new(body, MAX_BODY as usize).collect();
        let Ok(read) = tokio::time::timeout(BODY_TIMEOUT, read).await else {
            return Ok(response(
                Reply::error(408, "the request took too long to come"),
                hsts,
            ));
        };
        match read {
            Err(e) if e.downcast_ref::<LengthLimitError>().is_some() => {
                Reply::error(413, "request too large")
            }
            Err(e) => Reply::error(400, &format!("cannot read the request: {e}")),
            Ok(collected) => {
                let body = collected.to_bytes();
                let method = parts.method.as_str().to_owned();
                let url = parts
                    .uri
                    .path_and_query()
                    .map_or_else(|| "/".to_owned(), |p| p.as_str().to_owned());
                let (host, origin, content_type, cookie, csrf) = (
                    header("Host"),
                    header("Origin"),
                    header("Content-Type"),
                    header("Cookie"),
                    header(crate::CSRF_HEADER),
                );
                let background = header(crate::BACKGROUND_HEADER).is_some();
                tokio::task::spawn_blocking(move || {
                    app.respond(&HttpRequest {
                        method: &method,
                        url: &url,
                        host: host.as_deref(),
                        origin: origin.as_deref(),
                        content_type: content_type.as_deref(),
                        cookie: cookie.as_deref(),
                        csrf: csrf.as_deref(),
                        body: &body,
                        remote: Some(remote),
                        background,
                        who: None,
                    })
                })
                .await
                .unwrap_or_else(|_| Reply::error(500, "internal error"))
            }
        }
    };
    Ok(response(reply, hsts))
}

/// Streams a console's output (see [`crate::consoles`]).
fn console_output(
    parts: &hyper::http::request::Parts,
    remote: SocketAddr,
    app: &App<'static>,
) -> Response<Body> {
    let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
    let found = app.console_output(&HttpRequest {
        method: "GET",
        url: parts.uri.path_and_query().map_or("", |p| p.as_str()),
        host: header("Host"),
        cookie: header("Cookie"),
        remote: Some(remote),
        background: true,
        ..HttpRequest::default()
    });
    let (console, from) = match found {
        Ok(found) => found,
        Err(reply) => return response(reply, app.hsts),
    };
    let (stream, start, end) = console.attach(from);
    let (mut tx, body) = Channel::<Bytes, io::Error>::new(4);
    tokio::spawn(async move {
        let mut at = start;
        loop {
            match console.next(stream, at) {
                Next::Bytes(data, to) => {
                    if tx.send_data(data.into()).await.is_err() {
                        // The browser went away.
                        break;
                    }
                    at = to;
                }
                Next::Wait => console.wait(stream, at).await,
                Next::End => break,
            }
        }
        console.detach(stream);
    });
    let mut answer = response(
        Reply::new(200, "application/octet-stream", Vec::new()),
        app.hsts,
    );
    if let Ok(at) = format!("{start} {end}").parse() {
        answer.headers_mut().insert(CONSOLE_AT_HEADER, at);
    }
    *answer.body_mut() = body.boxed();
    answer
}

/// Receives a file uploaded into a folder (see [`App::file_upload_start`]):
/// written as it comes, to a hidden file the server named, which gets its
/// name once all of it is on the disk.
async fn file_upload(
    parts: &hyper::http::request::Parts,
    mut body: Incoming,
    declared: Option<u64>,
    remote: SocketAddr,
    app: Arc<App<'static>>,
) -> Reply {
    use std::io::Write;
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let url = parts
        .uri
        .path_and_query()
        .map_or_else(|| FILE_UPLOAD_PATH.to_owned(), |p| p.as_str().to_owned());
    let (host, origin, cookie, csrf) = (
        header("Host"),
        header("Origin"),
        header("Cookie"),
        header(crate::CSRF_HEADER),
    );
    let Some(declared) = declared else {
        return Reply::error(411, "give the file's length");
    };
    let started = {
        let (app, url, host, origin, cookie, csrf) = (
            app.clone(),
            url.clone(),
            host.clone(),
            origin.clone(),
            cookie.clone(),
            csrf.clone(),
        );
        tokio::task::spawn_blocking(move || {
            app.file_upload_start(
                &HttpRequest {
                    method: "POST",
                    url: &url,
                    host: host.as_deref(),
                    origin: origin.as_deref(),
                    cookie: cookie.as_deref(),
                    csrf: csrf.as_deref(),
                    remote: Some(remote),
                    ..HttpRequest::default()
                },
                declared,
            )
        })
        .await
    };
    let (file, upload) = match started {
        Ok(Ok(started)) => started,
        Ok(Err(reply)) => return reply,
        Err(_) => return Reply::error(500, "internal error"),
    };
    // Written on a thread of its own, so a slow disk does not hold up
    // tokio; to the disk before the file is named.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(8);
    let writer = tokio::task::spawn_blocking(move || {
        let mut file = file;
        let mut written = 0u64;
        while let Some(data) = rx.blocking_recv() {
            file.write_all(&data)?;
            written += data.len() as u64;
        }
        file.sync_all()?;
        Ok::<u64, io::Error>(written)
    });
    let mut whole = true;
    while let Some(frame) = body.frame().await {
        match frame {
            Ok(frame) => {
                if let Ok(data) = frame.into_data() {
                    if tx.send(data).await.is_err() {
                        whole = false;
                        break;
                    }
                }
            }
            Err(_) => {
                whole = false;
                break;
            }
        }
    }
    drop(tx);
    let written = match writer.await {
        Ok(Ok(n)) => n,
        _ => {
            whole = false;
            0
        }
    };
    let whole = whole && written == declared;
    tokio::task::spawn_blocking(move || {
        app.file_upload_end(
            &HttpRequest {
                method: "POST",
                url: &url,
                cookie: cookie.as_deref(),
                remote: Some(remote),
                ..HttpRequest::default()
            },
            &upload,
            whole,
            written,
        )
    })
    .await
    .unwrap_or_else(|_| Reply::error(500, "internal error"))
}

/// Receives a backup of the stick's settings: small, so read whole, but only
/// from who is logged in.
async fn stick_upload(
    parts: &hyper::http::request::Parts,
    body: Incoming,
    declared: Option<u64>,
    remote: SocketAddr,
    app: Arc<App<'static>>,
) -> Reply {
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let (host, origin, cookie, csrf) = (
        header("Host"),
        header("Origin"),
        header("Cookie"),
        header(crate::CSRF_HEADER),
    );
    let url = parts
        .uri
        .path_and_query()
        .map_or_else(|| STICK_UPLOAD_PATH.to_owned(), |p| p.as_str().to_owned());
    let ask = move |app: &App<'static>, data: Option<&[u8]>| {
        let req = HttpRequest {
            method: "POST",
            url: &url,
            host: host.as_deref(),
            origin: origin.as_deref(),
            cookie: cookie.as_deref(),
            csrf: csrf.as_deref(),
            remote: Some(remote),
            ..HttpRequest::default()
        };
        app.upload_checks(&req)?;
        Ok::<Option<Reply>, Reply>(data.map(|d| app.stick_uploaded(&req, d)))
    };
    let too_big = || Reply::error(413, "too large to be a backup of the settings");
    let broken = |_| Err(Reply::error(500, "internal error"));
    let (first, again) = (app.clone(), ask.clone());
    if let Err(reply) = tokio::task::spawn_blocking(move || again(&first, None))
        .await
        .unwrap_or_else(broken)
    {
        return reply;
    }
    if declared.is_some_and(|n| n > MAX_STICK_UPLOAD) {
        return too_big();
    }
    let data = match Limited::new(body, MAX_STICK_UPLOAD as usize)
        .collect()
        .await
    {
        Ok(collected) => collected.to_bytes(),
        Err(e) if e.downcast_ref::<LengthLimitError>().is_some() => return too_big(),
        Err(e) => return Reply::error(400, &format!("cannot read the request: {e}")),
    };
    match tokio::task::spawn_blocking(move || ask(&app, Some(&data)))
        .await
        .unwrap_or_else(broken)
    {
        Ok(Some(reply)) | Err(reply) => reply,
        Ok(None) => Reply::error(500, "internal error"),
    }
}

/// Receives a release zip (see [`App::upload_allowed`]): its body written
/// to a file as it comes, then installed.
async fn upload(
    parts: &hyper::http::request::Parts,
    mut body: Incoming,
    declared: Option<u64>,
    remote: SocketAddr,
    app: Arc<App<'static>>,
) -> Reply {
    use std::io::Write;
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let (host, origin, cookie, csrf) = (
        header("Host"),
        header("Origin"),
        header("Cookie"),
        header(crate::CSRF_HEADER),
    );
    let request = move |body: &'static [u8]| HttpRequest {
        method: "POST",
        url: UPLOAD_PATH,
        host: None,
        origin: None,
        content_type: None,
        cookie: None,
        csrf: None,
        body,
        remote: Some(remote),
        background: false,
        who: None,
    };
    let allowed = {
        let app = app.clone();
        let (host, origin, cookie, csrf) =
            (host.clone(), origin.clone(), cookie.clone(), csrf.clone());
        tokio::task::spawn_blocking(move || {
            app.upload_allowed(&HttpRequest {
                host: host.as_deref(),
                origin: origin.as_deref(),
                cookie: cookie.as_deref(),
                csrf: csrf.as_deref(),
                ..request(&[])
            })
        })
        .await
        .unwrap_or_else(|_| Err(Reply::error(500, "internal error")))
    };
    let to = match allowed {
        Ok(to) => to,
        Err(reply) => return reply,
    };
    if declared.is_some_and(|n| n > MAX_UPLOAD) {
        return Reply::error(413, "too large to be a Paritas release");
    }
    // Refused before it is sent, rather than once memory runs out.
    #[cfg(target_os = "linux")]
    if let (Some(n), Some((free, _))) = (declared, to.parent().and_then(paritasd::update::space)) {
        if n + (64 << 20) > free {
            return Reply::error(
                507,
                &format!(
                    "not enough free memory to hold the upload ({} MiB, {} MiB free)",
                    n >> 20,
                    free >> 20
                ),
            );
        }
    }
    let failed = |e: String| {
        let _ = std::fs::remove_file(&to);
        Reply::error(500, &format!("cannot keep the upload: {e}"))
    };
    let mut file = match std::fs::File::create(&to) {
        Ok(f) => f,
        Err(e) => return failed(e.to_string()),
    };
    let mut size = 0u64;
    while let Some(frame) = body.frame().await {
        let frame = match frame {
            Ok(f) => f,
            Err(e) => {
                let _ = std::fs::remove_file(&to);
                return Reply::error(400, &format!("the upload was cut off: {e}"));
            }
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        size += data.len() as u64;
        if size > MAX_UPLOAD {
            let _ = std::fs::remove_file(&to);
            return Reply::error(413, "too large to be a Paritas release");
        }
        // Into memory (a tmpfs): quick enough not to hold up tokio.
        if let Err(e) = file.write_all(&data) {
            return failed(e.to_string());
        }
    }
    drop(file);
    let allow_unsigned = parts
        .uri
        .query()
        .is_some_and(|q| q.split('&').any(|p| p == "unsigned=1"));
    tokio::task::spawn_blocking(move || {
        app.uploaded(
            &HttpRequest {
                cookie: cookie.as_deref(),
                ..request(&[])
            },
            &to,
            allow_unsigned,
        )
    })
    .await
    .unwrap_or_else(|_| Reply::error(500, "internal error"))
}

fn response(reply: Reply, hsts: bool) -> Response<Body> {
    let mut builder = Response::builder()
        .status(reply.status)
        .header("Content-Type", reply.content_type)
        .header("Cache-Control", "no-store");
    for (name, value) in SECURITY_HEADERS {
        builder = builder.header(name, value);
    }
    if hsts {
        builder = builder.header(crate::HSTS.0, crate::HSTS.1);
    }
    if let Some(cookie) = &reply.set_cookie {
        builder = builder.header("Set-Cookie", cookie);
    }
    if let Some(name) = &reply.download {
        builder = builder.header(
            "Content-Disposition",
            crate::disposition(name, reply.inline),
        );
    }
    if reply.status == 405 {
        builder = builder.header("Allow", "GET, HEAD, POST");
    }
    if let Some(stream) = reply.stream {
        if let Some(bytes) = stream.bytes {
            builder = builder.header(CONTENT_LENGTH, bytes);
        }
        return builder
            .body(file_body(stream.file))
            .expect("valid response");
    }
    builder
        .body(
            Full::new(Bytes::from(reply.body))
                .map_err(|never| match never {})
                .boxed(),
        )
        .expect("valid response")
}

/// A body sending `file`, read on a thread of its own as the client takes
/// it.
fn file_body(file: crate::Reader) -> Body {
    use std::io::Read;
    let (mut tx, body) = Channel::<Bytes, io::Error>::new(4);
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let mut file = file;
        let mut buf = vec![0u8; STREAM_CHUNK];
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = Bytes::copy_from_slice(&buf[..n]);
                    if runtime.block_on(tx.send_data(chunk)).is_err() {
                        // The client went away.
                        break;
                    }
                }
                Err(e) => {
                    tx.abort(e);
                    break;
                }
            }
        }
    });
    body.boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_cannot_take_every_connection() {
        let open = Open::default();
        let ip = |n: u8| IpAddr::from([192, 0, 2, n]);
        let mut slots: Vec<Slot> = (0..MAX_FROM_ONE)
            .map(|_| open.take(ip(1)).unwrap())
            .collect();
        assert!(open.take(ip(1)).is_none());
        // The same address, as an IPv6 socket has it.
        assert!(open.take("::ffff:192.0.2.1".parse().unwrap()).is_none());
        assert!(open.take(ip(2)).is_some());
        slots.pop();
        assert!(open.take(ip(1)).is_some());
        drop(slots);
        assert!(open.0.lock().unwrap().is_empty());
        let all: Vec<Slot> = (0..MAX_CONNECTIONS)
            .map(|n| open.take(ip((n / MAX_FROM_ONE) as u8)).unwrap())
            .collect();
        assert!(open.take(ip(200)).is_none());
        drop(all);
    }

    #[test]
    fn locations() {
        assert_eq!(
            https_location("paritas.local", "/", 443),
            "https://paritas.local/"
        );
        assert_eq!(
            https_location("paritas.local:80", "/a?b", 443),
            "https://paritas.local/a?b"
        );
        assert_eq!(
            https_location("10.0.0.5:8080", "/", 8443),
            "https://10.0.0.5:8443/"
        );
        assert_eq!(
            https_location("[fe80::1]:80", "/", 443),
            "https://[fe80::1]/"
        );
        assert_eq!(
            https_location("[fe80::1]", "/x", 8443),
            "https://[fe80::1]:8443/x"
        );
        assert_eq!(host_only("a:b:c"), "a:b:c");
    }
}
