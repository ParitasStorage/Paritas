//! HTTP and HTTPS for the web interface (hyper on tokio). Requests are
//! answered by [`App::respond`] on tokio's blocking threads, since it talks
//! to the control socket and hashes passwords.

use crate::{App, HttpRequest, MAX_BODY, Reply, SECURITY_HEADERS};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Incoming;
use hyper::header::{CONTENT_LENGTH, HOST};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;

/// How long a client has to finish the TLS handshake, or to send a
/// request's headers.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

/// The first byte of a TLS handshake.
const TLS_HANDSHAKE: u8 = 0x16;

/// A listening web server.
pub struct Web {
    listener: std::net::TcpListener,
    addr: SocketAddr,
    tls: Option<Arc<rustls::ServerConfig>>,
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
        })
    }

    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Answers requests until `stop` is set.
    pub fn run(self, app: Arc<App<'static>>, stop: &AtomicBool) -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(8)
            .enable_all()
            .build()?;
        let acceptor = self.tls.map(TlsAcceptor::from);
        let result = runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(self.listener)?;
            let mut tick = tokio::time::interval(Duration::from_millis(200));
            while !stop.load(Ordering::SeqCst) {
                tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok((stream, remote)) => {
                            tokio::spawn(connection(stream, remote, acceptor.clone(), app.clone()));
                        }
                        Err(e) => {
                            eprintln!("paritas web: {e}");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    },
                    _ = tick.tick() => {}
                }
            }
            Ok(())
        });
        runtime.shutdown_timeout(Duration::from_secs(2));
        result
    }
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
    let host = req.headers().get(HOST).and_then(|h| h.to_str().ok());
    let path = req.uri().path_and_query().map_or("/", |p| p.as_str());
    let reply = match host {
        Some(host) => Response::builder()
            .status(308)
            .header("Location", format!("https://{host}{path}"))
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from("This page is served over HTTPS.\n"))),
        None => Response::builder()
            .status(400)
            .body(Full::new(Bytes::from("Use https://\n"))),
    };
    Ok(reply.expect("valid response"))
}

async fn handle(
    req: Request<Incoming>,
    remote: SocketAddr,
    app: Arc<App<'static>>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let (parts, body) = req.into_parts();
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let declared_too_big = header(CONTENT_LENGTH.as_str())
        .and_then(|n| n.parse::<u64>().ok())
        .is_some_and(|n| n > MAX_BODY);
    let reply = if declared_too_big {
        Reply::error(413, "request too large")
    } else {
        match Limited::new(body, MAX_BODY as usize).collect().await {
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
                    })
                })
                .await
                .unwrap_or_else(|_| Reply::error(500, "internal error"))
            }
        }
    };
    Ok(response(reply))
}

fn response(reply: Reply) -> Response<Full<Bytes>> {
    let mut builder = Response::builder()
        .status(reply.status)
        .header("Content-Type", reply.content_type)
        .header("Cache-Control", "no-store");
    for (name, value) in SECURITY_HEADERS {
        builder = builder.header(name, value);
    }
    if let Some(cookie) = &reply.set_cookie {
        builder = builder.header("Set-Cookie", cookie);
    }
    if reply.status == 405 {
        builder = builder.header("Allow", "GET, HEAD, POST");
    }
    builder
        .body(Full::new(Bytes::from(reply.body)))
        .expect("valid response")
}
