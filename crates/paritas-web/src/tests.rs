use super::*;
use crate::auth::{PasswordSource, hash_password};
use crate::demo::Demo;
use std::io::Write;
use std::net::TcpStream;

const PASSWORD: &str = "test password";

fn app(backend: &dyn Backend, local: bool) -> App<'_> {
    let auth = Auth::new(PasswordSource::Fixed(hash_password(PASSWORD).unwrap()));
    App::new(backend, auth, local, false)
}

fn get<'a>(url: &'a str) -> HttpRequest<'a> {
    HttpRequest {
        method: "GET",
        url,
        host: Some("localhost:8080"),
        ..HttpRequest::default()
    }
}

fn post<'a>(url: &'a str, body: &'a str) -> HttpRequest<'a> {
    HttpRequest {
        method: "POST",
        url,
        host: Some("localhost:8080"),
        origin: Some("http://localhost:8080"),
        content_type: Some("application/json"),
        body: body.as_bytes(),
        ..HttpRequest::default()
    }
}

fn json(r: &Reply) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

/// Logs in; returns the cookie header to send and the CSRF token.
fn login(app: &App) -> (String, String) {
    let body = format!(r#"{{"password":"{PASSWORD}"}}"#);
    let r = app.respond(&post("/api/login", &body));
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let set = r.set_cookie.clone().unwrap();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    let pair = set.split(';').next().unwrap().to_owned();
    (pair, json(&r)["csrf"].as_str().unwrap().to_owned())
}

#[test]
fn routes() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let page = app.respond(&get("/"));
    assert_eq!(page.status, 200);
    assert!(String::from_utf8(page.body).unwrap().contains("app.js"));
    assert_eq!(
        app.respond(&get("/app.js?v=1")).content_type,
        "text/javascript; charset=utf-8"
    );
    assert_eq!(app.respond(&get("/style.css")).status, 200);
    assert_eq!(app.respond(&get("/icon.svg")).status, 200);
    assert_eq!(app.respond(&get("/nope")).status, 404);
    assert_eq!(app.respond(&get("/../Cargo.toml")).status, 404);
    assert_eq!(app.respond(&get("/api/stop")).status, 405);
    let put = HttpRequest {
        method: "PUT",
        ..get("/")
    };
    assert_eq!(app.respond(&put).status, 405);
}

#[test]
fn status_api() {
    let demo = Demo::new();
    let on = json(&app(&demo, true).respond(&get("/api/status")));
    assert_eq!(on["running"], true);
    assert_eq!(on["status"]["members"].as_array().unwrap().len(), 6);

    struct Fixed(StatusResult);
    impl Backend for Fixed {
        fn status(&self) -> StatusResult {
            self.0.clone()
        }
        fn disks(&self) -> Result<Vec<paritasd::control::DiskInfo>, String> {
            unimplemented!()
        }
        fn replace(&self, _: &str, _: &Path) -> Result<String, String> {
            unimplemented!()
        }
        fn stop(&self) -> Result<String, String> {
            unimplemented!()
        }
        fn detach(&self, _: &Path) -> Result<String, String> {
            unimplemented!()
        }
        fn rescan(&self) -> Result<String, String> {
            unimplemented!()
        }
    }
    let off = Fixed(Ok(None));
    assert_eq!(
        json(&app(&off, true).respond(&get("/api/status"))),
        json!({ "running": false })
    );
    let broken = Fixed(Err("permission denied".into()));
    let r = app(&broken, true).respond(&get("/api/status"));
    assert_eq!(r.status, 502);
    assert_eq!(json(&r)["error"], "permission denied");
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
    let demo = Demo::new();
    let local = app(&demo, true);
    let evil = HttpRequest {
        host: Some("evil.example"),
        ..get("/")
    };
    assert_eq!(local.respond(&evil).status, 403);
    let none = HttpRequest {
        host: None,
        ..get("/")
    };
    assert_eq!(local.respond(&none).status, 403);
    // Listening on the network, any host name is accepted.
    let lan = HttpRequest {
        host: Some("nas.lan"),
        ..get("/")
    };
    assert_eq!(app(&demo, false).respond(&lan).status, 200);
}

#[test]
fn logging_in() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let session = json(&app.respond(&get("/api/session")));
    assert_eq!(session["logged_in"], false);
    assert_eq!(session["password_set"], true);
    assert_eq!(session["login_allowed"], true);
    assert_eq!(session["csrf"], Value::Null);

    let wrong = app.respond(&post("/api/login", r#"{"password":"nope"}"#));
    assert_eq!(wrong.status, 401);
    assert_eq!(wrong.set_cookie, None);
    assert_eq!(app.respond(&post("/api/login", "{}")).status, 400);
    assert_eq!(app.respond(&post("/api/login", "{oops")).status, 400);

    let (cookie, csrf) = login(&app);
    let me = HttpRequest {
        cookie: Some(&cookie),
        ..get("/api/session")
    };
    let session = json(&app.respond(&me));
    assert_eq!(session["logged_in"], true);
    assert_eq!(session["csrf"], csrf.as_str());
    // A forged cookie is not a session.
    let forged = HttpRequest {
        cookie: Some("paritas_session=0000"),
        ..get("/api/session")
    };
    assert_eq!(json(&app.respond(&forged))["logged_in"], false);

    // Logging out needs the CSRF token, and ends the session.
    let out = HttpRequest {
        cookie: Some(&cookie),
        ..post("/api/logout", "")
    };
    assert_eq!(app.respond(&out).status, 403);
    let out = HttpRequest {
        csrf: Some(&csrf),
        ..out
    };
    let r = app.respond(&out);
    assert_eq!(r.status, 200);
    assert!(r.set_cookie.unwrap().contains("Max-Age=0"));
    assert_eq!(json(&app.respond(&me))["logged_in"], false);
}

#[test]
fn no_password_set() {
    let demo = Demo::new();
    let path = std::env::temp_dir().join(format!("paritas-nopw-{}", std::process::id()));
    let app = App::new(&demo, Auth::new(PasswordSource::File(path)), true, false);
    assert_eq!(
        json(&app.respond(&get("/api/session")))["password_set"],
        false
    );
    let r = app.respond(&post("/api/login", r#"{"password":"anything"}"#));
    assert_eq!(r.status, 403);
    assert!(
        json(&r)["error"]
            .as_str()
            .unwrap()
            .contains("paritas web-password")
    );
}

#[test]
fn network_listener_is_read_only() {
    let demo = Demo::new();
    let app = app(&demo, false);
    let lan = |r: HttpRequest<'static>| HttpRequest {
        host: Some("nas.lan:8080"),
        origin: r.origin.map(|_| "http://nas.lan:8080"),
        ..r
    };
    let session = json(&app.respond(&lan(get("/api/session"))));
    assert_eq!(session["login_allowed"], false);
    let body = format!(r#"{{"password":"{PASSWORD}"}}"#);
    let body: &'static str = Box::leak(body.into_boxed_str());
    let r = app.respond(&lan(post("/api/login", body)));
    assert_eq!(r.status, 403);
    assert_eq!(r.set_cookie, None);
    assert_eq!(app.respond(&lan(post("/api/stop", ""))).status, 401);
    assert_eq!(app.respond(&lan(get("/api/disks"))).status, 401);
}

#[test]
fn actions_need_session_csrf_origin_and_json() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&post("/api/stop", "")).status, 401);
    assert_eq!(
        app.respond(&post("/api/detach", r#"{"disk":"/dev/sde"}"#))
            .status,
        401
    );
    assert_eq!(app.respond(&post("/api/rescan", "")).status, 401);
    assert_eq!(app.respond(&get("/api/disks")).status, 401);
    let (cookie, csrf) = login(&app);
    let authed = |r: HttpRequest<'static>| -> Reply {
        let r = HttpRequest {
            cookie: Some(&cookie),
            ..r
        };
        app.respond(&r)
    };
    // No token, a wrong one, another origin, or not JSON: refused.
    assert_eq!(authed(post("/api/stop", "")).status, 403);
    let wrong = HttpRequest {
        csrf: Some("0000"),
        ..post("/api/stop", "")
    };
    assert_eq!(authed(wrong).status, 403);
    let csrf: &'static str = Box::leak(csrf.into_boxed_str());
    let cross = HttpRequest {
        csrf: Some(csrf),
        origin: Some("http://evil.example"),
        ..post("/api/stop", "")
    };
    assert_eq!(authed(cross).status, 403);
    let form = HttpRequest {
        csrf: Some(csrf),
        content_type: Some("application/x-www-form-urlencoded"),
        ..post("/api/stop", "")
    };
    assert_eq!(authed(form).status, 415);
    assert_eq!(demo.status().unwrap().unwrap().members[2].state, "missing");

    // Properly: list disks, detach the old one, rescan, replace, stop.
    let disks = json(&authed(get("/api/disks")));
    assert_eq!(disks["disks"][0]["path"], "/dev/sde");
    assert_eq!(disks["disks"][0]["contents"]["kind"], "unreadable");
    assert_eq!(disks["disks"][1]["path"], "/dev/sdg");
    assert_eq!(disks["disks"][1]["contents"]["kind"], "blank");
    let with_csrf = |r: HttpRequest<'static>| HttpRequest {
        csrf: Some(csrf),
        ..r
    };
    let cross_detach = HttpRequest {
        origin: Some("http://evil.example"),
        ..with_csrf(post("/api/detach", r#"{"disk":"/dev/sde"}"#))
    };
    assert_eq!(authed(cross_detach).status, 403);
    assert_eq!(authed(with_csrf(post("/api/detach", "{}"))).status, 400);
    let detached = authed(with_csrf(post("/api/detach", r#"{"disk":"/dev/sde"}"#)));
    assert_eq!(detached.status, 200, "{:?}", json(&detached));
    assert!(
        json(&detached)["done"]
            .as_str()
            .unwrap()
            .contains("spun down")
    );
    assert_eq!(
        authed(with_csrf(post("/api/detach", r#"{"disk":"/dev/sdc"}"#))).status,
        409,
        "an array disk"
    );
    assert_eq!(authed(with_csrf(post("/api/rescan", ""))).status, 200);
    let disks = json(&authed(get("/api/disks")));
    assert!(
        disks.to_string().contains("/dev/sdk"),
        "the new disk is found"
    );
    let replace = |body: &'static str| HttpRequest {
        csrf: Some(csrf),
        ..post("/api/replace", body)
    };
    let refused = authed(replace(r#"{"member":"disk3","disk":"/dev/sdi"}"#));
    assert_eq!(refused.status, 409);
    assert!(
        json(&refused)["error"]
            .as_str()
            .unwrap()
            .contains("not blank")
    );
    assert_eq!(authed(replace(r#"{"member":"disk3"}"#)).status, 400);
    let ok = authed(replace(r#"{"member":"disk3","disk":"/dev/sdg"}"#));
    assert_eq!(ok.status, 200, "{:?}", json(&ok));
    assert_eq!(
        demo.status().unwrap().unwrap().members[2].state,
        "rebuilding"
    );
    let stop = HttpRequest {
        csrf: Some(csrf),
        ..post("/api/stop", "")
    };
    assert_eq!(authed(stop).status, 200);
    assert_eq!(demo.status().unwrap(), None);
}

fn raw(addr: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

#[test]
fn over_http() {
    let web = Web::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = web.addr();
    assert_ne!(addr.port(), 0);
    let demo = Demo::new();
    let app = app(&demo, true);
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        s.spawn(|| web.run(2, &stop, &app));
        let answer = raw(
            addr,
            "GET /api/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("Content-Security-Policy: default-src 'self'"));
        assert!(answer.contains("Cache-Control: no-store"));
        assert!(answer.contains(r#""running":true"#));
        let refused = raw(
            addr,
            "GET / HTTP/1.1\r\nHost: attacker.example\r\nConnection: close\r\n\r\n",
        );
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        let body = format!(r#"{{"password":"{PASSWORD}"}}"#);
        let login = raw(
            addr,
            &format!(
                "POST /api/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(login.starts_with("HTTP/1.1 200"), "{login}");
        assert!(login.contains("Set-Cookie: paritas_session="), "{login}");
        let big = "x".repeat(MAX_BODY as usize + 10);
        let too_big = raw(
            addr,
            &format!(
                "POST /api/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{big}",
                big.len()
            ),
        );
        assert!(too_big.starts_with("HTTP/1.1 413"), "{too_big}");
        stop.store(true, Ordering::SeqCst);
    });
}
