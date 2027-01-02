use super::*;
use crate::auth::{PasswordSource, hash_password};
use crate::demo::Demo;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

const PASSWORD: &str = "test password";

fn app(backend: &dyn Backend, local: bool) -> App<'_> {
    let auth = Auth::new(PasswordSource::Fixed(hash_password(PASSWORD).unwrap()));
    App::new(backend, auth, local, false, false)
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

/// A GET with a fresh session.
fn get_in(app: &App, url: &str) -> Reply {
    let (cookie, _) = login(app);
    app.respond(&HttpRequest {
        cookie: Some(&cookie),
        ..get(url)
    })
}

/// Without a login, nothing about the system is served: only the page,
/// and the session saying whether one can log in.
#[test]
fn nothing_without_a_login() {
    let demo = Demo::new();
    let app = app(&demo, true);
    for url in [
        "/api/status",
        "/api/shares",
        "/api/disks",
        "/api/users",
        "/api/system",
        "/api/notifications",
        "/api/notify",
        "/api/prefs",
        "/api/disk/disk2",
        "/api/files/roots",
        "/api/files/list?place=share/media",
        "/api/files/jobs",
        "/api/files/download?place=share/media&path=readme.txt",
        "/api/hardware",
        "/api/hardware/kernel-log",
        "/api/diagnostics",
    ] {
        assert_eq!(app.respond(&get(url)).status, 401, "{url}");
    }
    let session = json(&app.respond(&get("/api/session")));
    let mut keys: Vec<&String> = session.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "csrf",
            "demo",
            "logged_in",
            "login_allowed",
            "names",
            "password_set",
            "tls"
        ]
    );
    assert_eq!(session["csrf"], Value::Null);
    assert_eq!(get_in(&app, "/api/status").status, 200);
}

/// Spinning down: the delays, and spinning disks down now.
#[test]
fn spin_down() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let send = |url: &'static str, body: &'static str, token: Option<&str>| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: token,
            ..post(url, body)
        })
    };
    assert_eq!(
        send("/api/spindown", r#"{"disks":[],"minutes":30}"#, None).status,
        403,
        "needs the token"
    );
    let r = send("/api/spindown", r#"{"disks":[],"minutes":30}"#, Some(&csrf));
    assert_eq!(r.status, 200);
    let r = send(
        "/api/spindown",
        r#"{"disks":["parity 1"],"minutes":0}"#,
        Some(&csrf),
    );
    assert_eq!(r.status, 200);
    assert_eq!(
        send(
            "/api/spindown",
            r#"{"disks":[],"minutes":"x"}"#,
            Some(&csrf)
        )
        .status,
        400
    );
    assert_eq!(
        send("/api/spindown/now", r#"{"disks":["disk 2"]}"#, Some(&csrf)).status,
        200
    );
    let s = json(&app.respond(&HttpRequest {
        cookie: Some(&cookie),
        ..get("/api/status")
    }));
    let s = &s["status"];
    assert_eq!(s["spin_down_minutes"], 30);
    let member = |name: &str| {
        s["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == name)
            .unwrap()["spin"]
            .clone()
    };
    assert_eq!(member("parity P")["minutes"], 0);
    assert_eq!(member("parity P")["own"], true);
    assert_eq!(member("disk 1")["minutes"], 30);
    assert!(member("disk 2")["down_since"].is_u64());
    assert!(member("disk 1")["down_since"].is_null());
}

/// The logs kept: listed and downloaded, logged in only.
#[test]
fn logs() {
    let demo = Demo::new();
    let app = app(&demo, true);
    for url in [
        "/api/logs",
        "/api/logs/current",
        "/api/logs/2026-12-16-213000-warnings.log",
    ] {
        assert_eq!(app.respond(&get(url)).status, 401, "{url}");
    }
    let (cookie, _) = login(&app);
    let fetch = |url: &'static str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..get(url)
        })
    };
    let list = json(&fetch("/api/logs"));
    assert_eq!(list["logs"][0]["name"], "2026-12-16-213000-warnings.log");
    assert_eq!(list["logs"][0]["whole"], false);
    let r = fetch("/api/logs/2026-12-16-213000-warnings.log");
    assert_eq!(r.status, 200);
    assert_eq!(
        r.download.as_deref(),
        Some("paritas-2026-12-16-213000-warnings.log")
    );
    assert!(String::from_utf8_lossy(&r.body).contains("answering slowly"));
    assert_eq!(fetch("/api/logs/../secrets").status, 404);
    let r = fetch("/api/logs/current");
    assert_eq!(r.status, 200);
    assert!(r.download.unwrap().starts_with("paritas-log-"));
}

/// Updates: where they stand, the releases, installing one (by version,
/// or uploaded), and going back to the previous version.
#[test]
fn updates() {
    let demo = Demo::new();
    let app = app(&demo, true);
    for url in ["/api/update", "/api/update/releases"] {
        assert_eq!(app.respond(&get(url)).status, 401, "{url}");
    }
    let (cookie, csrf) = login(&app);
    let read = |url: &'static str| {
        json(&app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..get(url)
        }))
    };
    let send = |url: &'static str, body: &'static str, token: Option<&str>| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: token,
            ..post(url, body)
        })
    };
    let u = read("/api/update");
    assert_eq!(u["update"]["running"], "0.1.0");
    assert_eq!(u["update"]["restart_needed"], false);
    let r = read("/api/update/releases");
    let list = r["releases"].as_array().unwrap();
    assert!(
        list.iter()
            .any(|r| r["version"] == "0.2.0" && r["newer"] == true)
    );

    assert_eq!(
        send("/api/update/install", r#"{"version":"0.2.0"}"#, None).status,
        403
    );
    assert_eq!(send("/api/update/install", "{}", Some(&csrf)).status, 400);
    let r = send("/api/update/install", r#"{"version":"9.9.9"}"#, Some(&csrf));
    assert_eq!(r.status, 409, "not published");
    let r = send("/api/update/install", r#"{"version":"0.2.0"}"#, Some(&csrf));
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let u = read("/api/update");
    assert_eq!(u["update"]["restart_needed"], true);
    assert_eq!(u["update"]["installed"], "0.2.0");
    assert_eq!(u["update"]["job"]["phase"], "done");
    let r = send("/api/update/rollback", "{}", Some(&csrf));
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert_eq!(read("/api/update")["update"]["restart_needed"], false);

    // An upload: refused without a session or its token, kept where the
    // backend says, and installed from there.
    fn upload<'a>(cookie: Option<&'a str>, token: Option<&'a str>) -> HttpRequest<'a> {
        HttpRequest {
            cookie,
            csrf: token,
            ..post(UPLOAD_PATH, "")
        }
    }
    assert_eq!(
        app.upload_allowed(&upload(None, None)).unwrap_err().status,
        401
    );
    assert_eq!(
        app.upload_allowed(&upload(Some(&cookie), None))
            .unwrap_err()
            .status,
        403
    );
    let from_elsewhere = HttpRequest {
        origin: Some("https://evil.example"),
        ..upload(Some(&cookie), Some(&csrf))
    };
    assert_eq!(app.upload_allowed(&from_elsewhere).unwrap_err().status, 403);
    let to = app
        .upload_allowed(&upload(Some(&cookie), Some(&csrf)))
        .unwrap();
    assert!(to.ends_with("upload.zip"));
    std::fs::write(&to, b"PK").unwrap();
    let r = app.uploaded(&upload(Some(&cookie), Some(&csrf)), &to, false);
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert!(!to.exists(), "the upload is removed once installed");
}

/// The stick's state, a backup to the array, and its settings to download.
#[test]
fn stick() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/stick")).status, 401);
    assert_eq!(
        app.respond(&get("/api/stick/archive")).status,
        401,
        "keys are in it"
    );
    let (cookie, csrf) = login(&app);
    let read = |url: &'static str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..get(url)
        })
    };
    let s = json(&read("/api/stick"));
    assert_eq!(s["stick"]["present"], true);
    let before = s["stick"]["backups"].as_array().unwrap().len();
    let r = app.respond(&HttpRequest {
        cookie: Some(&cookie),
        csrf: Some(&csrf),
        ..post("/api/stick/backup", "{}")
    });
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert_eq!(
        json(&read("/api/stick"))["stick"]["backups"]
            .as_array()
            .unwrap()
            .len(),
        before + 1
    );
    let tar = read("/api/stick/archive");
    assert_eq!(tar.status, 200);
    assert_eq!(tar.content_type, "application/x-tar");
    assert!(
        tar.download
            .as_deref()
            .is_some_and(|n| n.starts_with("paritas-settings-") && n.ends_with(".tar"))
    );
    assert_eq!(&tar.body[257..262], b"ustar");
    assert_eq!(
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..post("/api/stick/backup", "{}")
        })
        .status,
        403,
        "a backup needs the CSRF token"
    );

    // Restoring: only a backup the server lists, on any disk it is on.
    let s = json(&read("/api/stick"));
    let newest = &s["stick"]["backups"][0];
    let copy = newest["copies"][0].as_str().unwrap().to_string();
    let restore = |path: &str| {
        let body = serde_json::json!({ "path": path }).to_string();
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/stick/restore", Box::leak(body.into_boxed_str()))
        })
    };
    let r = restore(newest["path"].as_str().unwrap());
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert!(json(&r)["done"].as_str().unwrap().contains("restart"));
    assert_eq!(restore(&copy).status, 200);
    for other in [
        "/etc/shadow",
        "/mnt/disk1/.paritas/stick-backups/stick-1.tar",
        "",
    ] {
        let r = restore(other);
        assert_eq!(r.status, 400, "{other}");
    }
    assert_eq!(
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..post("/api/stick/restore", "{}")
        })
        .status,
        403,
        "a restore needs the CSRF token"
    );
    for path in ["/api/system/restart", "/api/system/off"] {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..post(path, "{}")
        });
        assert_eq!(r.status, 403, "{path} needs the CSRF token");
        assert_eq!(app.respond(&post(path, "{}")).status, 401, "{path}");
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, "{}")
        });
        assert_eq!(r.status, 200, "{:?}", json(&r));
    }
}

/// The page's preferences are kept by the backend, and checked.
#[test]
fn web_prefs() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let send = |body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/prefs", body)
        })
    };
    let r = send(r#"{"getting_started_hidden":true,"skipped_steps":["share"]}"#);
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let got = json(&app.respond(&HttpRequest {
        cookie: Some(&cookie),
        ..get("/api/prefs")
    }));
    assert_eq!(got["prefs"]["getting_started_hidden"], true);
    assert_eq!(got["prefs"]["skipped_steps"][0], "share");
    assert_eq!(
        got["prefs"]["dashboard_view"], "array",
        "the array view is the default"
    );
    let r =
        send(r#"{"dashboard_view":"chassis","chassis":{"layout":"top","bays":30,"per_row":15}}"#);
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let got = json(&app.respond(&HttpRequest {
        cookie: Some(&cookie),
        ..get("/api/prefs")
    }));
    assert_eq!(got["prefs"]["dashboard_view"], "chassis");
    assert_eq!(got["prefs"]["chassis"]["layout"], "top");
    assert_eq!(got["prefs"]["chassis"]["bays"], 30);
    assert_eq!(send(r#"{"chassis":{"bays":61}}"#).status, 400);
    assert_eq!(send(r#"{"dashboard_view":"list"}"#).status, 400);
    let r = send(r#"{"skipped_steps":["array"]}"#);
    assert_eq!(r.status, 400);
    assert!(
        json(&r)["error"]
            .as_str()
            .unwrap()
            .contains("cannot be skipped")
    );
    let r = app.respond(&post("/api/prefs", "{}"));
    assert_eq!(r.status, 401);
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
    let on = json(&get_in(&app(&demo, true), "/api/status"));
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
        fn replace(&self, _: &str, _: &Path, _: bool) -> Result<String, String> {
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
        fn format(&self, _: &str, _: &str, _: bool, _: Option<bool>) -> Result<String, String> {
            unimplemented!()
        }
        fn shares(&self) -> Result<Option<Vec<paritasd::shares::ShareStatus>>, String> {
            unimplemented!()
        }
        fn save_share(&self, _: paritasd::shares::ShareConfig) -> Result<String, String> {
            unimplemented!()
        }
        fn remove_share(&self, _: &str, _: bool) -> Result<String, String> {
            unimplemented!()
        }
        fn users(&self) -> Result<Vec<String>, String> {
            unimplemented!()
        }
        fn add_user(&self, _: &str, _: &str) -> Result<String, String> {
            unimplemented!()
        }
        fn set_password(&self, _: &str, _: &str) -> Result<String, String> {
            unimplemented!()
        }
        fn remove_user(&self, _: &str) -> Result<String, String> {
            unimplemented!()
        }
    }
    let off = Fixed(Ok(None));
    assert_eq!(
        json(&get_in(&app(&off, true), "/api/status")),
        json!({ "running": false, "stopped": null })
    );
    let broken = Fixed(Err("permission denied".into()));
    let r = get_in(&app(&broken, true), "/api/status");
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
    // Left by an earlier run with the same process id, perhaps.
    let _ = std::fs::remove_file(&path);
    let auth = Auth::new(PasswordSource::File(path));
    let code = auth.setup_code().unwrap().unwrap();
    let app = App::new(&demo, auth, true, false, false);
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
    // Whoever has the code from the server's screen chooses it, and is
    // logged in.
    assert_eq!(app.respond(&get("/api/setup")).status, 405);
    let r = app.respond(&post("/api/setup", r#"{"password":"first password"}"#));
    assert_eq!(r.status, 400, "{:?}", json(&r));
    let setup = |code: &str, password: &str| -> Reply {
        let body = json!({ "code": code, "password": password }).to_string();
        app.respond(&post("/api/setup", Box::leak(body.into_boxed_str())))
    };
    let r = setup(&code, "short");
    assert_eq!(r.status, 400, "{:?}", json(&r));
    let r = setup("ABCD-EFGH", "first password");
    assert_eq!(r.status, 403, "{:?}", json(&r));
    assert!(r.set_cookie.is_none());
    let r = setup(&code, "first password");
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let pair = r.set_cookie.clone().unwrap();
    let pair = pair.split(';').next().unwrap();
    let csrf = json(&r)["csrf"].as_str().unwrap().to_owned();
    let me = HttpRequest {
        cookie: Some(pair),
        ..get("/api/session")
    };
    let session = json(&app.respond(&me));
    assert_eq!(session["logged_in"], true);
    assert_eq!(session["password_set"], true);
    assert_eq!(session["csrf"], csrf.as_str());
    // Only once: then it is a login.
    assert_eq!(setup(&code, "other password").status, 409);
    let r = app.respond(&post("/api/login", r#"{"password":"first password"}"#));
    assert_eq!(r.status, 200);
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
    // Nor can the first password be chosen over plain HTTP from the network.
    let r = app.respond(&lan(post("/api/setup", body)));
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
    assert_eq!(
        app.respond(&post(
            "/api/format",
            r#"{"member":"disk4","filesystem":"xfs"}"#
        ))
        .status,
        401
    );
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
    // Format the disk without a filesystem; others are refused.
    assert_eq!(
        authed(with_csrf(post("/api/format", r#"{"member":"disk4"}"#))).status,
        400
    );
    let refused = authed(with_csrf(post(
        "/api/format",
        r#"{"member":"disk1","filesystem":"xfs"}"#,
    )));
    assert_eq!(refused.status, 409, "{:?}", json(&refused));
    let formatted = authed(with_csrf(post(
        "/api/format",
        r#"{"member":"disk4","filesystem":"xfs"}"#,
    )));
    assert_eq!(formatted.status, 200, "{:?}", json(&formatted));
    assert_eq!(
        demo.status().unwrap().unwrap().devices[3]
            .filesystem
            .as_deref(),
        Some("xfs")
    );
    // Shares: listing them and changing them need the session.
    let shares = json(&authed(get("/api/shares")));
    assert_eq!(shares["shares"][0]["config"]["name"], "backup");
    assert_eq!(
        app.respond(&post("/api/share", r#"{"name":"docs"}"#))
            .status,
        401
    );
    let bad = authed(with_csrf(post(
        "/api/share",
        r#"{"name":"docs","allocation":"nope"}"#,
    )));
    assert_eq!(bad.status, 400);
    let made = authed(with_csrf(post(
        "/api/share",
        r#"{"name":"docs","allocation":"fill-up","disks":[1,2]}"#,
    )));
    assert_eq!(made.status, 200, "{:?}", json(&made));
    let busy = authed(with_csrf(post("/api/share/remove", r#"{"name":"media"}"#)));
    assert_eq!(busy.status, 409);
    let deleted = authed(with_csrf(post(
        "/api/share/remove",
        r#"{"name":"media","delete_files":true}"#,
    )));
    assert_eq!(deleted.status, 200, "{:?}", json(&deleted));
    assert!(
        json(&deleted)["done"]
            .as_str()
            .unwrap()
            .contains("with its files")
    );
    let gone = authed(with_csrf(post("/api/share/remove", r#"{"name":"docs"}"#)));
    assert_eq!(gone.status, 200, "{:?}", json(&gone));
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
    // Creating an array: the lists are checked here, the rest by the server
    // (the demo has an array already).
    let create = |body: &'static str| HttpRequest {
        csrf: Some(csrf),
        ..post("/api/create", body)
    };
    assert_eq!(authed(create(r#"{"parity":"/dev/sdg"}"#)).status, 400);
    assert_eq!(
        authed(create(r#"{"parity":["/dev/sdg"],"data":[1]}"#)).status,
        400
    );
    let refused = authed(create(r#"{"parity":["/dev/sdg"],"data":["/dev/sdh"]}"#));
    assert_eq!(refused.status, 409, "{:?}", json(&refused));
    assert_eq!(
        app.respond(&post("/api/create", "{}")).status,
        401,
        "needs a login"
    );
    let add = |body: &'static str| HttpRequest {
        csrf: Some(csrf),
        ..post("/api/add", body)
    };
    assert_eq!(authed(add(r#"{"erase":true}"#)).status, 400);
    assert_eq!(authed(add(r#"{"disk":"/dev/sdg"}"#)).status, 409);
    let trust = |body: &'static str| HttpRequest {
        csrf: Some(csrf),
        ..post("/api/trust", body)
    };
    assert_eq!(authed(trust(r#"{"members":"disk 2"}"#)).status, 400);
    assert_eq!(authed(trust(r#"{"members":["disk 2"]}"#)).status, 409);
    let check = |body: &'static str| HttpRequest {
        csrf: Some(csrf),
        ..post("/api/check", body)
    };
    assert_eq!(authed(check(r#"{"policy":"report"}"#)).status, 400);
    assert_eq!(authed(check(r#"{"action":"schedule"}"#)).status, 400);
    assert_eq!(authed(check(r#"{"action":"start"}"#)).status, 200);
    assert_eq!(
        authed(check(r#"{"action":"start"}"#)).status,
        409,
        "one at a time"
    );
    assert_eq!(authed(check(r#"{"action":"cancel"}"#)).status, 200);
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
    // Stopped: the array as found, and a start.
    let stopped = json(&authed(get("/api/status")));
    assert_eq!(stopped["running"], false);
    assert_eq!(stopped["stopped"]["members"][2]["name"], "disk 3");
    assert_eq!(
        app.respond(&post("/api/start", "{}")).status,
        401,
        "needs a login"
    );
    let start = HttpRequest {
        csrf: Some(csrf),
        ..post("/api/start", r#"{"force":false}"#)
    };
    assert_eq!(authed(start).status, 200);
    assert_eq!(json(&authed(get("/api/status")))["running"], true);
}

fn raw(addr: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

/// A demo app that lives as long as the test process, as servers need.
fn static_app(local: bool, tls: bool) -> Arc<App<'static>> {
    let demo: &'static Demo = Box::leak(Box::new(Demo::new()));
    let auth = Auth::new(PasswordSource::Fixed(hash_password(PASSWORD).unwrap()));
    Arc::new(App::new(demo, auth, local, tls, false))
}

/// Runs `web` while `client` runs, then stops it.
fn with_server(web: Web, app: Arc<App<'static>>, client: impl FnOnce(SocketAddr)) {
    let addr = web.addr();
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        let server = s.spawn(|| web.run(app, &stop).unwrap());
        client(addr);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
    });
}

fn login_request(host: &str) -> String {
    let body = format!(r#"{{"password":"{PASSWORD}"}}"#);
    format!(
        "POST /api/login HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn over_http() {
    let web = Web::bind("127.0.0.1:0".parse().unwrap(), None).unwrap();
    assert_ne!(web.addr().port(), 0);
    with_server(web, static_app(true, false), |addr| {
        let answer = raw(
            addr,
            "GET /api/session HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        let lower = answer.to_ascii_lowercase();
        assert!(
            lower.contains("content-security-policy: default-src 'self'"),
            "{answer}"
        );
        assert!(lower.contains("cache-control: no-store"));
        assert!(answer.contains(r#""logged_in":false"#));
        let refused = raw(
            addr,
            "GET /api/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        );
        assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
        let refused = raw(
            addr,
            "GET / HTTP/1.1\r\nHost: attacker.example\r\nConnection: close\r\n\r\n",
        );
        assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        let login = raw(addr, &login_request("localhost"));
        assert!(login.starts_with("HTTP/1.1 200"), "{login}");
        let cookie = login
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
            .unwrap();
        assert!(
            cookie.contains("paritas_session=") && !cookie.contains("Secure"),
            "{cookie}"
        );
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
        // Headers that never finish are cut off rather than held forever.
        let mut slow = TcpStream::connect(addr).unwrap();
        slow.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n")
            .unwrap();
        slow.set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        let mut rest = Vec::new();
        let _ = slow.read_to_end(&mut rest);
    });
}

/// A TLS client trusting only `cert`.
fn tls_get(addr: SocketAddr, cert_pem: &std::path::Path, request: &str) -> String {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, ServerName};
    let mut roots = rustls::RootCertStore::empty();
    for c in CertificateDer::pem_file_iter(cert_pem).unwrap() {
        roots.add(c.unwrap()).unwrap();
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = ServerName::try_from("localhost").unwrap();
    let conn = rustls::ClientConnection::new(Arc::new(config), name).unwrap();
    let mut tls = rustls::StreamOwned::new(conn, TcpStream::connect(addr).unwrap());
    tls.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = tls.read_to_string(&mut answer);
    answer
}

#[test]
fn over_https() {
    let dir = std::env::temp_dir().join(format!("paritas-https-{}", std::process::id()));
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    let tls = crate::tls::load(&cert, &key, true).unwrap();
    // Listening on the network (not loopback) over HTTPS: logging in works.
    // Not on Windows, whose firewall asks about each new build of the tests.
    let everywhere = if cfg!(windows) {
        "127.0.0.1:0"
    } else {
        "0.0.0.0:0"
    };
    let web = Web::bind(everywhere.parse().unwrap(), Some(tls.config)).unwrap();
    let port = web.addr().port();
    with_server(web, static_app(false, true), |_| {
        let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let session = tls_get(
            addr,
            &cert,
            "GET /api/session HTTP/1.1\r\nHost: nas.lan\r\nConnection: close\r\n\r\n",
        );
        assert!(session.starts_with("HTTP/1.1 200"), "{session}");
        assert!(session.contains(r#""login_allowed":true"#) && session.contains(r#""tls":true"#));
        // A self-signed certificate: browsers are not told to insist on
        // HTTPS, which would stop them accepting it.
        assert!(
            !session
                .to_ascii_lowercase()
                .contains("strict-transport-security")
        );
        let login = tls_get(addr, &cert, &login_request("nas.lan"));
        assert!(login.starts_with("HTTP/1.1 200"), "{login}");
        let cookie = login
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
            .unwrap();
        assert!(cookie.ends_with("; Secure"), "{cookie}");
        // Plain HTTP to the HTTPS port is redirected.
        let plain = raw(
            addr,
            "GET /index.html?x=1 HTTP/1.1\r\nHost: nas.lan:8443\r\nConnection: close\r\n\r\n",
        );
        assert!(plain.starts_with("HTTP/1.1 308"), "{plain}");
        assert!(
            plain
                .to_ascii_lowercase()
                .contains("location: https://nas.lan:8443/index.html?x=1"),
            "{plain}"
        );
    });
    // A plain HTTP port that sends everything to HTTPS, on its port.
    let tls = crate::tls::load(&cert, &key, false).unwrap();
    let mut web = Web::bind("127.0.0.1:0".parse().unwrap(), Some(tls.config)).unwrap();
    let https = web.addr().port();
    let http = web.redirect_from("127.0.0.1:0".parse().unwrap()).unwrap();
    with_server(web, static_app(false, true), |_| {
        let plain = raw(
            http,
            "GET /#/main HTTP/1.1\r\nHost: nas.lan:80\r\nConnection: close\r\n\r\n",
        );
        assert!(plain.starts_with("HTTP/1.1 308"), "{plain}");
        let location = format!("location: https://nas.lan:{https}/");
        assert!(plain.to_ascii_lowercase().contains(&location), "{plain}");
    });
    let mut plain = Web::bind("127.0.0.1:0".parse().unwrap(), None).unwrap();
    assert!(plain.redirect_from("127.0.0.1:0".parse().unwrap()).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn https_origin_and_logins() {
    let demo = Demo::new();
    let auth = Auth::new(PasswordSource::Fixed(hash_password(PASSWORD).unwrap()));
    let app = App::new(&demo, auth, false, true, false);
    let body = format!(r#"{{"password":"{PASSWORD}"}}"#);
    let login = HttpRequest {
        host: Some("nas.lan"),
        origin: Some("https://nas.lan"),
        ..post("/api/login", &body)
    };
    assert_eq!(app.respond(&login).status, 200);
    // Over HTTPS, an http:// origin is another site.
    let downgraded = HttpRequest {
        host: Some("nas.lan"),
        origin: Some("http://nas.lan"),
        ..post("/api/login", &body)
    };
    assert_eq!(app.respond(&downgraded).status, 403);
}

#[test]
fn system_settings() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/system")).status, 401);
    assert_eq!(
        app.respond(&post(
            "/api/system/root-password",
            r#"{"password":"long enough"}"#
        ))
        .status,
        401
    );
    assert_eq!(app.respond(&get("/api/system/root-password")).status, 405);
    let (cookie, csrf) = login(&app);
    let send = |r: HttpRequest<'_>| -> Reply {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..r
        })
    };
    let info = json(&send(get("/api/system")))["system"].clone();
    assert_eq!(info["settings"]["hostname"], "paritas");
    assert_eq!(info["settings"]["network"], json!({ "mode": "dhcp" }));
    assert_eq!(info["root_password_set"], false);
    assert!(info["timezones"].as_array().unwrap().len() > 3);

    let good = r#"{"hostname":"tower","timezone":"Europe/London",
        "network":{"mode":"static","interface":"enp2s0","address":"192.168.1.10/24",
                   "gateway":"192.168.1.1","dns":["192.168.1.1"]},
        "ssh_keys":["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGg4cXk2bmV3a2V5 me@pc"]}"#;
    let r = send(post("/api/system", good));
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let info = json(&send(get("/api/system")))["system"].clone();
    assert_eq!(info["settings"]["hostname"], "tower");
    assert_eq!(info["settings"]["network"]["address"], "192.168.1.10/24");
    assert_eq!(info["interfaces"][0]["addresses"][0], "192.168.1.10/24");

    for bad in [
        good.replace("tower", "no good"),
        good.replace("Europe/London", "Mars/Olympus"),
        good.replace("/24", ""),
        good.replace("ssh-ed25519 AAAA", "ssh-ed25519 AA!A"),
        r#"{"hostname":"x"}"#.to_string(),
    ] {
        let r = send(post("/api/system", &bad));
        assert!((400..500).contains(&r.status), "{bad}: {}", r.status);
        assert!(json(&r)["error"].is_string(), "{bad}");
    }
    assert_eq!(
        json(&send(get("/api/system")))["system"]["settings"]["hostname"],
        "tower",
        "a refused change changes nothing"
    );

    let r = send(post("/api/system/root-password", r#"{"password":"short"}"#));
    assert!(r.status >= 400);
    let r = send(post(
        "/api/system/root-password",
        r#"{"password":"long enough"}"#,
    ));
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert_eq!(
        json(&send(get("/api/system")))["system"]["root_password_set"],
        true
    );

    // The demo's clock starts months behind; setting it moves it.
    let now = paritasd::notify::now();
    let info = json(&send(get("/api/system")))["system"].clone();
    assert!(info["time"].as_u64().unwrap() < now - 200 * 86400);
    assert_eq!(info["clock_synced"], false);
    assert_eq!(send(get("/api/system/clock")).status, 405);
    assert!(send(post("/api/system/clock", r#"{"time":"soon"}"#)).status == 400);
    assert!(send(post("/api/system/clock", r#"{"time":1000}"#)).status >= 400);
    let body = format!(r#"{{"time":{now}}}"#);
    let r = send(post("/api/system/clock", &body));
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let time = json(&send(get("/api/system")))["system"]["time"]
        .as_u64()
        .unwrap();
    assert!(time.abs_diff(now) < 5, "{time} {now}");
}

#[test]
fn notifications_and_settings() {
    let demo = Demo::new();
    let app = app(&demo, true);
    for path in ["/api/notifications", "/api/notify", "/api/disk/disk4"] {
        assert_eq!(app.respond(&get(path)).status, 401, "{path}");
    }
    assert_eq!(app.respond(&get("/api/notify/test")).status, 405);
    let (cookie, csrf) = login(&app);
    let send = |r: HttpRequest<'_>| -> Reply {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..r
        })
    };
    let list = json(&send(get("/api/notifications")));
    assert_eq!(list["unread"], 2);
    let newest = &list["notifications"][0];
    assert_eq!(newest["level"], "alert");
    let id = newest["id"].as_u64().unwrap();
    let r = send(post(
        "/api/notifications/read",
        &format!(r#"{{"ids":[{id}]}}"#),
    ));
    assert_eq!(json(&r)["done"], "1 notification marked read");
    assert_eq!(json(&send(get("/api/notifications")))["unread"], 1);
    assert_eq!(
        send(post("/api/notifications/read", r#"{"ids":"x"}"#)).status,
        400
    );
    send(post("/api/notifications/read", "{}"));
    assert_eq!(json(&send(get("/api/notifications")))["unread"], 0);

    // Settings: secrets are hidden, and kept when sent back hidden.
    let info = json(&send(get("/api/notify")))["notify"].clone();
    let text = info.to_string();
    assert!(!text.contains("demo-password"), "{text}");
    assert_eq!(
        info["settings"]["email"]["password"],
        paritasd::notify::KEPT
    );
    let mut settings = info["settings"].clone();
    settings["push"]
        .as_array_mut()
        .unwrap()
        .push(json!({"service": "gotify", "url": "https://gotify.example.com", "token": "Ab12", "level": "alert"}));
    settings["usage_warning"] = json!(85);
    let r = send(post("/api/notify", &settings.to_string()));
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let info = json(&send(get("/api/notify")))["notify"].clone();
    assert_eq!(info["settings"]["usage_warning"], 85);
    assert_eq!(info["settings"]["push"][1]["token"], paritasd::notify::KEPT);
    assert_eq!(info["settings"]["push"][1]["id"], 2);
    let r = send(post("/api/notify/test", "{}"));
    assert!(
        json(&r)["done"]
            .as_str()
            .unwrap()
            .contains("Gotify (gotify.example.com)")
    );
    assert_eq!(
        json(&send(get("/api/notify")))["notify"]["deliveries"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    // A bad one is refused, and changes nothing.
    let mut bad = info["settings"].clone();
    bad["email"]["to"] = json!(["not an address"]);
    let r = send(post("/api/notify", &bad.to_string()));
    assert!(
        json(&r)["error"]
            .as_str()
            .unwrap()
            .contains("not an email address")
    );
    let r = send(post(
        "/api/notify/test",
        &json!({ "settings": bad }).to_string(),
    ));
    assert!(r.status >= 400);
    assert_eq!(
        json(&send(get("/api/notify")))["notify"]["settings"],
        info["settings"]
    );

    // Acknowledging disk 4's counts clears its warning, until undone.
    let r = send(post("/api/disk/acknowledge", r#"{"member":"disk4"}"#));
    assert!(
        json(&r)["done"].as_str().unwrap().contains("acknowledged"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let s = json(&send(get("/api/status")))["status"].clone();
    let disk4 = s["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "disk 4")
        .unwrap()
        .clone();
    assert_eq!(disk4["health"]["state"], "ok");
    assert_eq!(disk4["health"]["acknowledged"].as_array().unwrap().len(), 2);
    let r = send(post("/api/disk/acknowledge", r#"{"member":"disk1"}"#));
    assert!(json(&r)["error"].as_str().unwrap().contains("no count"));
    send(post(
        "/api/disk/acknowledge",
        r#"{"member":"disk4","undo":true}"#,
    ));
    let s = json(&send(get("/api/status")))["status"].clone();
    let disk4 = s["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "disk 4")
        .unwrap()
        .clone();
    assert_eq!(disk4["health"]["state"], "warning");

    // Disks: details, and a self-test that runs.
    let d = json(&send(get("/api/disk/disk4")))["disk"].clone();
    assert_eq!(d["name"], "disk 4");
    assert_eq!(d["history"].as_array().unwrap().len(), 30);
    assert_eq!(d["self_tests"]["supported"], true);
    assert!(d["self_tests"]["running"].is_null());
    let missing = json(&send(get("/api/disk/disk3")))["disk"].clone();
    assert_eq!(missing["self_tests"]["note"], "the disk is not present");
    assert!(send(get("/api/disk/disk9")).status >= 400);
    let r = send(post(
        "/api/disk/self-test",
        r#"{"member":"disk4","test":"long"}"#,
    ));
    assert!(
        json(&r)["done"]
            .as_str()
            .unwrap()
            .contains("extended self-test started")
    );
    let d = json(&send(get("/api/disk/disk4")))["disk"].clone();
    assert_eq!(d["self_tests"]["running"], 100);
    let r = send(post(
        "/api/disk/self-test",
        r#"{"member":"disk4","test":"short"}"#,
    ));
    assert!(
        json(&r)["error"]
            .as_str()
            .unwrap()
            .contains("already running")
    );
    let r = send(post(
        "/api/disk/self-test",
        r#"{"member":"disk4","test":"abort"}"#,
    ));
    assert_eq!(json(&r)["done"], "disk 4: self-test stopped");
    let d = json(&send(get("/api/disk/disk4")))["disk"].clone();
    assert_eq!(d["self_tests"]["log"][0]["status"], "Aborted by host");
    assert_eq!(d["self_tests"]["log"][0]["kind"], "Extended offline");
    assert_eq!(
        send(post(
            "/api/disk/self-test",
            r#"{"member":"disk3","test":"short"}"#
        ))
        .status,
        409
    );
    assert_eq!(
        send(post(
            "/api/disk/self-test",
            r#"{"member":"disk1","test":"bogus"}"#
        ))
        .status,
        400
    );

    let r = send(post("/api/notifications/clear", "{}"));
    assert_eq!(r.status, 200);
    assert_eq!(
        json(&send(get("/api/notifications")))["notifications"],
        json!([])
    );
}

/// The file browser, on the demo's made-up files.
#[test]
fn files() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let get_ = |url: &str| -> Reply {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..get(url)
        })
    };
    let post_ = |url: &str, body: &str| -> Reply {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(url, body)
        })
    };
    let roots = json(&get_("/api/files/roots"));
    let places: Vec<&str> = roots["roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["place"].as_str().unwrap())
        .collect();
    assert!(places.contains(&"share/media"), "{places:?}");
    assert!(places.contains(&"unassigned/OLD_LAPTOP"), "{places:?}");

    // A folder, given in the query, percent-encoded.
    let r = get_("/api/files/list?place=share%2Fmedia&path=photos%2F2024");
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert_eq!(json(&r)["entries"].as_array().unwrap().len(), 2);
    assert_eq!(get_("/api/files/list").status, 400);
    assert_eq!(
        get_("/api/files/list?place=share/media&path=nothing").status,
        409
    );
    assert_eq!(
        get_("/api/files/list?place=share/media&path=../etc").status,
        409
    );

    // Making a folder needs the CSRF token, as every POST.
    let body = r#"{"place":"share/media","path":"","name":"new"}"#;
    let without = app.respond(&HttpRequest {
        cookie: Some(&cookie),
        ..post("/api/files/folder", body)
    });
    assert_eq!(without.status, 403);
    assert_eq!(post_("/api/files/folder", body).status, 200);
    assert_eq!(post_("/api/files/folder", body).status, 409);
    let r = post_(
        "/api/files/rename",
        r#"{"place":"share/media","path":"new","name":"newer"}"#,
    );
    assert_eq!(r.status, 200, "{:?}", json(&r));

    // A copy whose name is taken is refused, saying which; then kept.
    let op = |conflict: &str| {
        format!(
            r#"{{"op":{{"kind":"copy","place":"share/media","items":["readme.txt"],"to_place":"share/media","to_path":"newer","conflict":"{conflict}"}}}}"#
        )
    };
    assert_eq!(post_("/api/files/op", &op("refuse")).status, 200);
    let r = post_("/api/files/op", &op("refuse"));
    assert_eq!(r.status, 409);
    assert_eq!(json(&r)["error"], "taken where they go: readme.txt");
    assert_eq!(post_("/api/files/op", &op("keep-both")).status, 200);
    let names: Vec<String> = json(&get_("/api/files/list?place=share/media&path=newer"))["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["readme (1).txt", "readme.txt"]);
    // The rename made before is listed too, to undo.
    let jobs = json(&get_("/api/files/jobs"));
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 3);
    assert!(jobs["jobs"][0]["undo_until"].as_u64().unwrap() > jobs["now"].as_u64().unwrap());
    let last = jobs["jobs"][0]["id"].as_u64().unwrap();
    let undo = format!(r#"{{"id":{last}}}"#);
    assert_eq!(post_("/api/files/undo", &undo).status, 200);
    assert_eq!(post_("/api/files/undo", &undo).status, 409, "once only");
    let names: Vec<String> = json(&get_("/api/files/list?place=share/media&path=newer"))["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["readme.txt"], "the copy kept beside is gone");
    let r = get_("/api/files/where?place=share/media&path=films/Night%20Train.mp4");
    assert_eq!(json(&r)["roots"][0]["place"], "disk/1");
    let r = get_("/api/files/zip?place=share/media&item=films");
    assert_eq!(r.status, 409, "the demo makes no zips");
    assert_eq!(get_("/api/files/zip?place=share/media").status, 400);
    assert_eq!(
        post_("/api/files/op", r#"{"op":{"kind":"explode"}}"#).status,
        400
    );

    // A download is streamed, saved under its name; an image may be shown.
    let r = get_("/api/files/download?place=share/media&path=readme.txt");
    assert_eq!(r.status, 200);
    assert_eq!(r.content_type, "application/octet-stream");
    assert_eq!(r.download.as_deref(), Some("readme.txt"));
    assert!(!r.inline);
    let mut stream = r.stream.unwrap();
    assert_eq!(stream.bytes, Some(1200));
    let mut data = Vec::new();
    stream.file.read_to_end(&mut data).unwrap();
    assert_eq!(data.len(), 1200);
    let r = get_("/api/files/download?place=share/media&path=photos/2024/garden.jpg&inline=1");
    assert_eq!((r.content_type, r.inline), ("image/jpeg", true));
    // Never HTML or SVG shown inline.
    assert_eq!(inline_type("page.html"), None);
    assert_eq!(inline_type("icon.svg"), None);
    assert_eq!(
        get_("/api/files/download?place=share/media&path=films").status,
        409
    );

    // Unassigned disks are mounted to browse, and unmounted.
    let r = post_("/api/disk/unmount", r#"{"disk":"/dev/sdi"}"#);
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert!(
        !get_("/api/files/roots")
            .body
            .windows(10)
            .any(|w| w == b"OLD_LAPTOP")
    );
    assert_eq!(
        post_("/api/disk/mount", r#"{"disk":"/dev/sdi"}"#).status,
        200
    );
    assert_eq!(
        post_("/api/disk/mount", r#"{"disk":"/dev/sdi"}"#).status,
        409
    );
}

#[test]
fn queries_and_file_names() {
    assert_eq!(
        query("/x?place=share%2Fmedia&path=a+b%20c&flag&bad=%zz%e2%82%ac#frag"),
        [
            ("place".to_owned(), "share/media".to_owned()),
            ("path".to_owned(), "a b c".to_owned()),
            ("flag".to_owned(), String::new()),
            ("bad".to_owned(), "%zz\u{20ac}".to_owned()),
        ]
    );
    assert!(query("/x").is_empty());
    // A '%' before a character of more than one byte is kept as it is.
    assert_eq!(query("/x?a=%\u{e9}9")[0].1, "%\u{e9}9");
    assert_eq!(
        disposition("naïve \"plan\".txt", false),
        "attachment; filename=\"na_ve _plan_.txt\"; filename*=UTF-8''na%C3%AFve%20%22plan%22.txt"
    );
    assert!(disposition("a.png", true).starts_with("inline; "));
}

/// The cache: shown in the status, its mover started and stopped, its
/// settings changed, and removed (refused while shares' files are on it)
/// and made again on an unassigned disk.
#[test]
fn cache() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/cache.js")).status, 200);
    assert_eq!(app.respond(&get("/api/cache")).status, 405);
    let (cookie, csrf) = login(&app);
    let send = |url: &'static str, body: &'static str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(url, body)
        })
    };
    let anonymous = app.respond(&post("/api/cache/mover", r#"{"action":"start"}"#));
    assert_eq!(anonymous.status, 401, "needs a login");
    let status = |app: &App| json(&get_in(app, "/api/status"))["status"]["cache"].clone();
    let cache = status(&app);
    assert_eq!(cache["mount_point"], "/mnt/cache");
    assert!(cache["unprotected_bytes"].as_u64().unwrap() > 0);
    assert_eq!(cache["config"]["mover_at"], "03:40");

    let r = send("/api/cache/mover", r#"{"action":"start"}"#);
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert!(status(&app)["mover"]["running"].is_object());
    assert_eq!(
        send("/api/cache/mover", r#"{"action":"start"}"#).status,
        409
    );
    let r = send("/api/cache/remove", "{}");
    assert!(
        json(&r)["error"]
            .as_str()
            .unwrap()
            .contains("mover is running")
    );
    assert_eq!(send("/api/cache/mover", r#"{"action":"stop"}"#).status, 200);
    assert_eq!(status(&app)["mover"]["last"]["cancelled"], true);
    assert_eq!(send("/api/cache/mover", "{}").status, 400, "needs action");

    assert_eq!(send("/api/cache/settings", "{}").status, 400);
    assert_eq!(
        send("/api/cache/settings", r#"{"mover_at":"25:00"}"#).status,
        409
    );
    let r = send(
        "/api/cache/settings",
        r#"{"mover_at":"off","min_free":1073741824}"#,
    );
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert!(status(&app)["config"]["mover_at"].is_null());
    assert_eq!(status(&app)["config"]["min_free"], 1u64 << 30);

    let r = send("/api/cache/remove", "{}");
    assert_eq!(r.status, 409);
    assert!(
        json(&r)["error"]
            .as_str()
            .unwrap()
            .contains("holds files of share media")
    );
    assert_eq!(send("/api/cache/remove", r#"{"force":true}"#).status, 200);
    assert!(status(&app).is_null());
    let shares = json(&get_in(&app, "/api/shares"));
    assert!(
        shares["shares"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["on_disks"][0] != "cache"),
        "no share is on the cache now"
    );

    assert_eq!(send("/api/cache", "{}").status, 400, "needs disk");
    let r = send("/api/cache", r#"{"disk":"/dev/nvme0n1"}"#);
    assert!(
        json(&r)["error"].as_str().unwrap().contains("in use"),
        "{:?}",
        json(&r)
    );
    let r = send("/api/cache", r#"{"disk":"/dev/sdi"}"#);
    assert!(json(&r)["error"].as_str().unwrap().contains("not blank"));
    let r = send("/api/cache", r#"{"disk":"/dev/sdh","filesystem":"btrfs"}"#);
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let cache = status(&app);
    assert_eq!(cache["device"], "/dev/sdh1");
    assert_eq!(cache["config"]["filesystem"], "btrfs");
    let disks = json(&get_in(&app, "/api/disks"));
    let paths: Vec<&str> = disks["disks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap())
        .collect();
    assert!(
        !paths.contains(&"/dev/sdh"),
        "the cache's disk is not unassigned"
    );
    assert!(paths.contains(&"/dev/nvme1n1"), "the old cache's disk is");
}

/// Tools › Hardware › Overview, PCI, USB and Kernel log.
#[test]
fn hardware() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/hardware.js")).status, 200);
    let hw = json(&get_in(&app, "/api/hardware"))["hardware"].clone();
    assert_eq!(hw["overview"]["cpu"], "Intel(R) N100");
    assert!(hw["overview"]["sensors"].as_array().unwrap().len() >= 3);
    let pci = hw["pci"].as_array().unwrap();
    assert!(
        pci.iter()
            .any(|d| d["driver"] == "ahci" && d["class_id"] == "0106")
    );
    assert!(
        pci.iter().any(|d| d["driver"].is_null()),
        "one without a driver"
    );
    let usb = hw["usb"].as_array().unwrap();
    assert!(
        usb.iter()
            .any(|d| d["drivers"][0] == "uas" && d["speed"] == 5000.0)
    );
    let log = json(&get_in(&app, "/api/hardware/kernel-log"))["log"].clone();
    let messages = log["messages"].as_array().unwrap();
    assert!(messages.iter().any(|m| m["level"] == 3), "errors");
    assert!(log["boot_time"].as_u64().unwrap() > 1_700_000_000);
    // Only GET.
    let (cookie, csrf) = login(&app);
    let r = app.respond(&HttpRequest {
        cookie: Some(&cookie),
        csrf: Some(&csrf),
        ..post("/api/hardware", "{}")
    });
    assert_ne!(r.status, 200);
}

/// Storage › Array: the arrays, and what is done to one by itself.
#[test]
fn arrays_by_themselves() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/arrays.js")).status, 200);
    assert_eq!(app.respond(&get("/quick.js")).status, 200);
    assert_eq!(app.respond(&get("/api/arrays")).status, 401);
    let list = || json(&get_in(&app, "/api/arrays"))["arrays"].clone();
    let main = &list()[0];
    assert_eq!(
        (&main["name"], &main["served"]),
        (&json!("Main"), &json!(true))
    );
    assert!(main["disks"].as_array().unwrap().len() >= 3);
    let (cookie, csrf) = login(&app);
    let send = |body: serde_json::Value| {
        let body = body.to_string();
        let r = HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/arrays/act", &body)
        };
        app.respond(&r).status
    };
    let id = &main["uuid"];
    assert_eq!(
        send(json!({"array": id, "action": "rename", "name": "Films"})),
        200
    );
    assert_eq!(list()[0]["name"], "Films");
    assert_ne!(send(json!({"array": id, "action": "stop"})), 200);
    assert_eq!(send(json!({"array": id})), 400);
}

/// Shares › Remote Shares: listed without a password, changed, forgotten.
#[test]
fn shares_of_other_computers() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/remotes.js")).status, 200);
    assert_eq!(app.respond(&get("/api/remotes")).status, 401);
    let (cookie, csrf) = login(&app);
    let send = |path, body: serde_json::Value| {
        let body = body.to_string();
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, &body)
        });
        (r.status, json(&r))
    };
    let list = || json(&get_in(&app, "/api/remotes"))["remotes"]["shares"].clone();
    assert_eq!(list().as_array().unwrap().len(), 2);
    let share = json!({"name": "Music", "host": "//nas/music", "share": "", "user": "anna",
        "password": "s3cret-word", "read_only": true});
    let (status, said) = send("/api/remotes", json!({ "share": share }));
    assert_eq!(
        (
            status,
            said["done"].as_str().unwrap().contains("to read only")
        ),
        (200, true)
    );
    assert!(!list().to_string().contains("s3cret-word"));
    let act = |what| json!({"name": "Music", "action": {"what": what}});
    assert_eq!(send("/api/remotes/act", act("disconnect")).0, 200);
    let music = list()
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "Music")
        .unwrap()
        .clone();
    assert_eq!(
        (&music["state"], &music["automatic"]),
        (&json!("off"), &json!(true))
    );
    assert_eq!(send("/api/remotes/act", act("forget")).0, 200);
    assert_ne!(send("/api/remotes/act", act("connect")).0, 200);
    assert_eq!(send("/api/remotes/act", act("erase")).0, 400);
    let bad = json!({"share": {"name": "x", "host": "nas", "share": "a,uid=0"}});
    assert_ne!(send("/api/remotes", bad).0, 200);
}

/// Tools › Deleted Files.
#[test]
fn deleted_files_are_found_and_brought_back() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/undelete.js")).status, 200);
    assert_eq!(app.respond(&get("/api/undelete")).status, 401);
    let page = json(&get_in(&app, "/api/undelete?filter=kids%20WORDS"))["undelete"].clone();
    assert_eq!(page["matching"], 1);
    assert_eq!(page["info"]["found"], 4);
}

/// Tools › Open Files.
#[test]
fn the_files_in_use() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/doubles.js")).status, 200);
    assert_eq!(app.respond(&get("/api/share/doubles")).status, 401);
    let doubles = json(&get_in(&app, "/api/share/doubles"))["doubles"].clone();
    assert_eq!(doubles["whole"], false, "not looked for yet");
    assert_eq!(app.respond(&get("/open-files.js")).status, 200);
    assert_eq!(app.respond(&get("/api/open-files")).status, 401);
    let open = json(&get_in(&app, "/api/open-files"))["open"].clone();
    let files = open["files"].as_array().unwrap();
    let film = files
        .iter()
        .find(|f| f["name"] == "kids/birthday.mp4")
        .unwrap();
    assert_eq!(film["users"][0]["kind"], "smb");
    assert_eq!(film["places"], json!(["disk 1"]));
}

/// Storage › Array: what each disk is attached to.
#[test]
fn what_the_disks_are_attached_to() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/drives.js")).status, 200);
    assert_eq!(app.respond(&get("/api/drives")).status, 401);
    let t = json(&get_in(&app, "/api/drives"))["drives"].clone();
    let parts = t["parts"].as_array().unwrap();
    let part = |id: &serde_json::Value| parts.iter().find(|p| p["id"] == *id).unwrap();
    let drives = t["drives"].as_array().unwrap();
    // One shelf behind the other, behind the card.
    let sdf = drives.iter().find(|d| d["disk"] == "/dev/sdf").unwrap();
    let rear = part(&sdf["parent"]);
    let front = part(&rear["parent"]);
    assert_eq!(
        (&rear["kind"], &front["kind"]),
        (&json!("expander"), &json!("expander"))
    );
    assert_eq!(part(&front["parent"])["name"], "SAS9211-8i");
    assert_eq!(sdf["bay"], 0);
    for d in drives {
        part(&d["parent"]);
    }
    assert_eq!(drives.iter().filter(|d| d["boot"] == true).count(), 1);
}

/// Settings › Diagnostics: a text file, with nothing personal in it.
#[test]
fn diagnostics() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let r = get_in(&app, "/api/diagnostics");
    assert_eq!(r.status, 200);
    assert!(
        r.content_type.starts_with("text/plain"),
        "{}",
        r.content_type
    );
    let name = r.download.clone().unwrap();
    assert!(
        name.starts_with("paritas-diagnostics-") && name.ends_with(".txt"),
        "{name}"
    );
    let text = String::from_utf8(r.body).unwrap();
    for section in [
        "# Paritas system diagnostics",
        "## System",
        "processor Intel(R) N100",
        "## Array (running)",
        "## Disks outside the array",
        "## Shares",
        "## Users",
        "\"count\": 2",
        "## System settings",
        "## Docker",
        "## Notification settings",
        "## Recent notifications",
        "## PCI devices",
        "## USB devices",
        "## Kernel warnings and errors",
        "## Services",
        "WDC WD80EFZZ",
        "\"filesystem\": \"xfs\"",
        "jellyfin/jellyfin:10.10",
    ] {
        assert!(text.contains(section), "{section} in:\n{text}");
    }
    // The demo's personal details: users, share names, serial numbers,
    // addresses, e-mail, the ntfy topic, the password, a file's name.
    for personal in [
        "alice",
        "bob",
        "\"backup\"",
        "/mnt/user/backup",
        "isos",
        "DEMOSDE4",
        "4C530001230915117283",
        "192.168.1.",
        "52:54:00:12:34",
        "10:ff:e0",
        "nas@example.com",
        "admin@example.com",
        "smtp.example.com",
        "ntfy.sh/paritas-demo",
        "birthday.mp4",
        "kids",
        "3f6c2a1e-8b4d-4e7a-9c15-0d2b6e8f4a71",
        "media-jellyfin-1",
        "appdata",
    ] {
        assert!(!text.contains(personal), "{personal} left in:\n{text}");
    }
}

/// Storage › Array › Assignment and Settings › Boot Disk: their pages, adding a
/// disk (as a data or a parity disk) only with every member active, and the boot stick's own details.
#[test]
fn assigning_disks() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/assign.js")).status, 200);
    let page = String::from_utf8(app.respond(&get("/")).body).unwrap();
    for id in [
        "data-page=\"storage/assign\"",
        "data-page=\"settings/boot\"",
        "id=\"assign-slots\"",
        "id=\"stick-panel\"",
        "src=\"/assign.js\"",
    ] {
        assert!(page.contains(id), "{id}");
    }
    assert!(
        !page.contains("create-dialog"),
        "Assign Disks makes the array"
    );
    let (cookie, csrf) = login(&app);
    let send = |path: &str, body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, body)
        })
    };
    let add = |body: &str| {
        let r = send("/api/add", body);
        (r.status, json(&r))
    };
    // Disk 3 is missing: that is replaced first, the array stopped or not.
    let (status, body) = add(r#"{"disk":"/dev/sdn"}"#);
    assert_eq!(status, 409, "{body:?}");
    let why = body["error"].as_str().unwrap();
    assert!(why.contains("every member is active"), "{why}");
    assert_eq!(send("/api/stop", "").status, 200);
    let (status, body) = add(r#"{"disk":"/dev/sdn"}"#);
    assert_eq!(status, 409, "{body:?}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("every member is active"),
        "{body:?}"
    );
    let (status, body) = add(r#"{"disk":"/dev/sdn","parity":true}"#);
    assert_eq!(status, 409, "{body:?}");
    assert!(body["error"].as_str().unwrap().contains("two parity disks"));
    // The disks can be listed while stopped, to choose from.
    let disks = json(&get_in(&app, "/api/disks"));
    let list = disks["disks"].as_array().unwrap();
    let big = list.iter().find(|d| d["path"] == "/dev/sdn").unwrap();
    assert!(big["bytes"].as_u64().unwrap() > 8_000_000_000_000);
    // The boot stick is never among them; its own page tells of it.
    assert!(!disks.to_string().contains("/dev/sdm"));
    let stick = json(&get_in(&app, "/api/stick"))["stick"].clone();
    assert_eq!(stick["disk"], "/dev/sdm");
    assert_eq!(stick["transport"], "usb");
    assert_eq!(stick["link_mbps"], 480);
    assert!(stick["disk_bytes"].as_u64().unwrap() > stick["bytes"].as_u64().unwrap());
}

/// Docker's pages, after Portainer's: every container, network and volume,
/// what is done to each, and a container's details and log.
#[test]
fn docker_objects() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/docker-templates.js")).status, 200);
    let page = String::from_utf8(app.respond(&get("/")).body).unwrap();
    for id in [
        "data-page=\"docker/templates\"",
        "data-page=\"docker/stacks\"",
        "data-page=\"docker/stack\"",
        "data-page=\"docker/containers\"",
        "data-page=\"docker/container\"",
        "data-page=\"docker/networks\"",
        "data-page=\"docker/volumes\"",
        "src=\"/docker-templates.js\"",
    ] {
        assert!(page.contains(id), "{id}");
    }
    assert_eq!(app.respond(&get("/api/docker/objects")).status, 401);
    let (cookie, csrf) = login(&app);
    let send = |path: &str, body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, body)
        });
        (r.status, json(&r))
    };
    let objects = json(&get_in(&app, "/api/docker/objects"))["objects"].clone();
    let names: Vec<&str> = objects["containers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["hello", "media-jellyfin-1"]);
    let jelly = &objects["containers"][1];
    assert_eq!(jelly["stack"], "media");
    assert!(jelly["networks"].is_array() && jelly["mounts"].is_array());
    assert!(
        objects["networks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["name"] == "bridge" && n["builtin"] == true)
    );
    let used = objects["volumes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "media_transcodes")
        .unwrap()
        .clone();
    assert_eq!(used["containers"][0], "media-jellyfin-1");

    let detail = json(&get_in(&app, "/api/docker/container?name=media-jellyfin-1"));
    assert_eq!(detail["container"]["stack"], "media");
    assert_eq!(detail["container"]["ports"][0]["container"], "8096/tcp");
    assert_eq!(get_in(&app, "/api/docker/container").status, 400);
    let logs = json(&get_in(
        &app,
        "/api/docker/container/logs?name=hello&lines=2",
    ));
    assert_eq!(logs["logs"].as_str().unwrap().lines().count(), 2);

    let (status, body) = send(
        "/api/docker/container/action",
        r#"{"name":"media-jellyfin-1","action":"stop"}"#,
    );
    assert_eq!(status, 200, "{body:?}");
    let (status, _) = send(
        "/api/docker/container/action",
        r#"{"name":"--all","action":"stop"}"#,
    );
    assert_eq!(status, 409, "an option is not a name");
    let (status, _) = send(
        "/api/docker/container/action",
        r#"{"name":"hello","action":"exec"}"#,
    );
    assert_eq!(status, 409);
    let state =
        json(&get_in(&app, "/api/docker"))["docker"]["projects"][0]["containers"][0]["state"]
            .clone();
    assert_eq!(state, "exited");

    let (status, body) = send(
        "/api/docker/network",
        r#"{"name":"lan","driver":"macvlan"}"#,
    );
    assert_eq!(status, 409, "{body:?}");
    assert!(body["error"].as_str().unwrap().contains("subnet"));
    assert_eq!(send("/api/docker/network", r#"{"driver":"bridge"}"#).0, 400);
    assert_eq!(send("/api/docker/network", r#"{"name":"lan"}"#).0, 200);
    assert_eq!(
        send("/api/docker/network/remove", r#"{"name":"bridge"}"#).0,
        409
    );
    assert_eq!(
        send("/api/docker/network/remove", r#"{"name":"lan"}"#).0,
        200
    );
    let (status, body) = send(
        "/api/docker/volume/remove",
        r#"{"name":"media_transcodes"}"#,
    );
    assert_eq!(status, 409, "in use, even stopped: {body:?}");
    assert_eq!(send("/api/docker/volume", r#"{"name":"spare"}"#).0, 200);
    assert_eq!(
        send("/api/docker/volume/remove", r#"{"name":"spare"}"#).0,
        200
    );
    assert_eq!(app.respond(&get("/api/docker/volume")).status, 405);
}

/// The console: opened, typed into and closed only by the login that
/// opened it, its output streamed (and again from its start), its end seen.
#[test]
fn console() {
    let app = static_app(true, false);
    let (cookie, csrf) = login(&app);
    let send = |path: &str, body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, body)
        });
        (r.status, json(&r))
    };
    assert_eq!(app.respond(&get("/console.js")).status, 200);
    assert_eq!(app.respond(&get("/network.js")).status, 200);
    assert_eq!(app.respond(&get("/api/console")).status, 401);
    assert_eq!(app.respond(&get("/api/console/open")).status, 405);
    let without_csrf = app.respond(&HttpRequest {
        cookie: Some(&cookie),
        ..post("/api/console/open", r#"{"cols":80,"rows":24}"#)
    });
    assert_eq!(without_csrf.status, 403);
    assert_eq!(send("/api/console/open", r#"{"cols":80}"#).0, 400);
    let (status, body) = send("/api/console/open", r#"{"cols":80,"rows":24}"#);
    assert_eq!(status, 200, "{body}");
    let id = body["id"].as_str().unwrap().to_owned();
    let with_id = |more: &str| format!(r#"{{"id":"{id}"{more}}}"#);
    let listed = |cookie: &str| {
        json(&app.respond(&HttpRequest {
            cookie: Some(cookie),
            ..get("/api/console")
        }))["consoles"]
            .clone()
    };
    assert_eq!(listed(&cookie), json!([id]));

    // Another login neither sees nor uses it.
    let (other, other_csrf) = login(&app);
    assert_eq!(listed(&other), json!([]));
    let stolen = app.respond(&HttpRequest {
        cookie: Some(&other),
        csrf: Some(&other_csrf),
        ..post("/api/console/input", &with_id(r#","data":"ls\r""#))
    });
    assert_eq!(stolen.status, 409);

    let web = Web::bind("127.0.0.1:0".parse().unwrap(), None).unwrap();
    with_server(web, app.clone(), |addr| {
        let output = |cookie: &str| {
            raw(
                addr,
                &format!(
                    "GET /api/console/output?id={id}&from=0 HTTP/1.1\r\nHost: localhost\r\n\
                     Cookie: {cookie}\r\nConnection: close\r\n\r\n"
                ),
            )
        };
        assert!(output(&other).starts_with("HTTP/1.1 404"));
        assert!(output("").starts_with("HTTP/1.1 401"));
        assert_eq!(
            send("/api/console/resize", &with_id(r#","cols":90,"rows":20"#)).0,
            200
        );
        assert_eq!(
            send(
                "/api/console/input",
                &with_id(r#","data":"echo hi there\r""#)
            )
            .0,
            200
        );
        // Streamed until the shell ends, which typing `exit` makes it do.
        let streamed = thread::scope(|s| {
            let reader = s.spawn(|| output(&cookie));
            thread::sleep(std::time::Duration::from_millis(300));
            assert_eq!(
                send("/api/console/input", &with_id(r#","data":"exit\r""#)).0,
                200
            );
            reader.join().unwrap()
        });
        assert!(streamed.contains("Paritas demo's console"), "{streamed}");
        assert!(streamed.contains("\r\nhi there\r\n"), "{streamed}");
        assert!(
            streamed.to_ascii_lowercase().contains("x-paritas-at: 0 "),
            "{streamed}"
        );
    });
    assert_eq!(listed(&cookie), json!([]), "ended");

    // Logging out closes what the login opened.
    let (_, body) = send("/api/console/open", r#"{"cols":80,"rows":24}"#);
    let id = body["id"].as_str().unwrap().to_owned();
    assert_eq!(send("/api/logout", "{}").0, 200);
    assert!(
        app.consoles
            .get(cookie.split_once('=').unwrap().1, &id)
            .is_err()
    );
}

/// Settings › Network has a page of its own, with what its diagram draws.
#[test]
fn network_page() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let page = String::from_utf8(app.respond(&get("/")).body).unwrap();
    for id in [
        "data-page=\"settings/network\"",
        "data-page=\"console\"",
        "id=\"netmap\"",
        "src=\"/network.js\"",
        "src=\"/console.js\"",
    ] {
        assert!(page.contains(id), "{id}");
    }
    let system = json(&get_in(&app, "/api/system"));
    assert_eq!(system["system"]["interfaces"][0]["gateway"], "192.168.1.1");
    let objects = json(&get_in(&app, "/api/docker/objects"));
    let network = objects["objects"]["networks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "media_default")
        .unwrap()
        .clone();
    assert_eq!(network["attached"][0]["name"], "media-jellyfin-1");
    assert_eq!(network["attached"][0]["address"], "172.18.0.2");
}

/// Virtual machines and packages: listed, changed, and a machine's screen
/// relayed whole, which is no console.
#[test]
fn machines_and_packages() {
    let app = static_app(true, false);
    assert_eq!(app.respond(&get("/vms.js")).status, 200);
    for api in ["/api/vms", "/api/vms/images", "/api/packages"] {
        assert_eq!(app.respond(&get(api)).status, 401, "{api}");
    }
    let page = String::from_utf8(app.respond(&get("/")).body).unwrap();
    for id in [
        "data-page=\"vms\"",
        "data-page=\"vms/machine\"",
        "data-page=\"vms/settings\"",
        "data-page=\"packages\"",
        "src=\"/vms.js\"",
    ] {
        assert!(page.contains(id), "{id}");
    }
    let (cookie, csrf) = login(&app);
    let send = |path: &str, body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, body)
        });
        (r.status, json(&r))
    };
    let read = |path: &str| {
        json(&app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..get(path)
        }))
    };

    // Packages.
    let package = || read("/api/packages")["packages"]["packages"][0].clone();
    assert_eq!(package()["name"], "iperf3");
    assert_eq!(package()["installed"], false);
    assert_eq!(send("/api/packages/install", "{}").0, 400);
    assert_eq!(send("/api/packages/install", r#"{"name":"nmap"}"#).0, 409);
    assert_eq!(send("/api/packages/install", r#"{"name":"iperf3"}"#).0, 200);
    assert_eq!(package()["installed"], true);
    assert_eq!(send("/api/packages/remove", r#"{"name":"iperf3"}"#).0, 200);

    // Machines.
    let machine = |name: &str| {
        read("/api/vms")["vms"]["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == name)
            .cloned()
    };
    assert_eq!(machine("debian-test").unwrap()["state"], "running");
    assert_eq!(
        machine("debian-test").unwrap()["addresses"][0]["network"],
        "private"
    );
    assert!(
        !read("/api/vms/images")["images"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let spec = |name: &str, iso: &str| {
        format!(
            r#"{{"new":true,"spec":{{"name":"{name}","cpus":1,"memory_mib":512,"disk_gib":8,"iso":"{iso}"}}}}"#
        )
    };
    assert_eq!(send("/api/vms/save", r#"{"new":true,"spec":{}}"#).0, 400);
    assert_eq!(
        send("/api/vms/save", &spec("Bad Name", "/mnt/user/a.iso")).0,
        409
    );
    assert_eq!(send("/api/vms/save", &spec("new", "/etc/shadow")).0, 409);
    assert_eq!(
        send("/api/vms/save", &spec("new", "/mnt/user/a.iso")).0,
        200
    );
    assert_eq!(machine("new").unwrap()["state"], "stopped");
    let act = |action: &str| {
        send(
            "/api/vms/action",
            &format!(r#"{{"name":"new","action":"{action}"}}"#),
        )
        .0
    };
    assert_eq!(act("explode"), 409);
    assert_eq!(send("/api/vms/screen", r#"{"name":"new"}"#).0, 409, "off");
    assert_eq!(act("start"), 200);
    assert_eq!(
        send("/api/vms/remove", r#"{"name":"new","disk":true}"#).0,
        409
    );

    // Its screen.
    let (status, body) = send("/api/vms/screen", r#"{"name":"new"}"#);
    assert_eq!(status, 200, "{body}");
    let id = body["id"].as_str().unwrap().to_owned();
    assert_eq!(read("/api/console")["consoles"], json!([]), "not a shell");
    let input = |hex: &str| {
        send(
            "/api/console/input",
            &format!(r#"{{"id":"{id}","hex":"{hex}"}}"#),
        )
        .0
    };
    assert_eq!(input("0"), 400);
    assert_eq!(input("zz"), 400);
    // Its version, no security, shared; then the whole picture asked for.
    let hello: String = b"RFB 003.008\n"
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(input(&format!("{hello}0101")), 200);
    assert_eq!(input("03000000000002800190"), 200);
    let web = Web::bind("127.0.0.1:0".parse().unwrap(), None).unwrap();
    with_server(web, app.clone(), |addr| {
        let mut s = TcpStream::connect(addr).unwrap();
        write!(
            s,
            "GET /api/console/output?id={id}&from=0 HTTP/1.1\r\nHost: localhost\r\n\
             Cookie: {cookie}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        // More than is kept for a console, and all of it comes.
        let (mut got, mut buf) = (Vec::new(), [0u8; 65536]);
        while got.len() < 640 * 400 * 4 {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0, "cut off at {}", got.len());
            got.extend_from_slice(&buf[..n]);
        }
        let start = String::from_utf8_lossy(&got[..1500]).into_owned();
        assert!(start.contains("RFB 003.008"), "{start}");
    });
    assert_eq!(act("force-off"), 200);
    assert_eq!(
        send("/api/vms/remove", r#"{"name":"new","disk":true}"#).0,
        200
    );
    assert!(machine("new").is_none());
}

/// Logging everyone out ends every login and its consoles; the demo's
/// password cannot be changed.
#[test]
fn everyone_logged_out() {
    let app = static_app(true, false);
    let ((mine, csrf), (other, _)) = (login(&app), login(&app));
    let send = |path: &str, body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&mine),
            csrf: Some(&csrf),
            ..post(path, body)
        })
    };
    assert_eq!(send("/api/password", r#"{"current":"x"}"#).status, 400);
    let fixed = send(
        "/api/password",
        &format!(r#"{{"current":"{PASSWORD}","new":"another pass"}}"#),
    );
    assert_eq!(fixed.status, 409);
    assert_eq!(app.respond(&post("/api/logout/all", "{}")).status, 401);
    let id = json(&send("/api/console/open", r#"{"cols":80,"rows":24}"#))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(send("/api/logout/all", "{}").status, 200);
    for cookie in [&mine, &other] {
        let r = app.respond(&HttpRequest {
            cookie: Some(cookie),
            ..get("/api/status")
        });
        assert_eq!(r.status, 401);
    }
    assert!(
        app.consoles
            .get(mine.split_once('=').unwrap().1, &id)
            .is_err()
    );
}

/// How often the disks test themselves is set, within limits.
#[test]
fn self_test_schedule() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let set = |body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/self-tests", body)
        });
        r.status
    };
    assert_eq!(app.respond(&post("/api/self-tests", "{}")).status, 401);
    assert_eq!(set("{}"), 400);
    assert_eq!(set(r#"{"every_days":3}"#), 409);
    assert_eq!(set(r#"{"every_days":0}"#), 200);
    let status = json(&get_in(&app, "/api/status"));
    assert_eq!(status["status"]["self_test_days"], 0);
}

/// Emptying a disk: planned, refused where it does not fit, started and
/// ended.
#[test]
fn emptying_a_disk() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/empty.js")).status, 200);
    assert_eq!(app.respond(&get("/api/empty")).status, 405);
    let (cookie, csrf) = login(&app);
    let send = |body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/empty", body)
        })
    };
    let now = || json(&get_in(&app, "/api/status"))["status"]["emptying"].clone();
    assert_eq!(app.respond(&post("/api/empty", "{}")).status, 401);
    assert_eq!(send("{}").status, 400);
    assert!(now().is_null());
    assert_eq!(send(r#"{"action":"start"}"#).status, 409, "not planned");
    // Disk 1 holds more than the others have room for.
    assert_eq!(send(r#"{"action":"plan","disk":"disk1"}"#).status, 200);
    let s = now();
    assert_eq!(s["phase"], "planned");
    let why = s["plan"]["problems"][0].as_str().unwrap();
    assert!(why.contains("do not fit"), "{why}");
    assert_eq!(send(r#"{"action":"start"}"#).status, 409, "does not fit");
    let onto_itself = r#"{"action":"plan","disk":"disk3","to":["disk3"]}"#;
    assert_eq!(send(onto_itself).status, 409);
    let r = send(r#"{"action":"plan","disk":"disk3","to":["disk2"]}"#);
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let s = now();
    assert_eq!(s["plan"]["problems"].as_array().unwrap().len(), 0);
    assert!(s["plan"]["shares"][0]["to"]["disk 2"].as_u64().unwrap() > 0);
    assert!(s["plan"]["shares"][0]["to"]["disk 1"].is_null());
    assert_eq!(send(r#"{"action":"start"}"#).status, 200);
    assert_eq!(now()["phase"], "moving");
    let r = send(r#"{"action":"plan","disk":"disk2"}"#);
    assert_eq!(r.status, 409, "one at a time");
    assert_eq!(send(r#"{"action":"stop"}"#).status, 200);
    assert!(now().is_null());
}

/// Scheduled checks keep to the hours chosen; what is not given stays.
#[test]
fn hours_for_scheduled_checks() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let send = |body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/check", body)
        });
        r.status
    };
    let now = || json(&get_in(&app, "/api/status"))["status"]["parity_check"].clone();
    assert!(now()["hours"].is_null());
    assert_eq!(send(r#"{"action":"schedule"}"#), 400);
    let both = r#"{"action":"schedule","every_days":60,"hours":"1:00-06:30"}"#;
    assert_eq!(send(both), 200);
    assert_eq!(now()["every_days"], 60);
    assert_eq!(now()["hours"]["from"], "01:00");
    // Bad ones change nothing.
    for hours in ["01:00-01:00", "night", "25:00-06:00", ""] {
        let body = format!(r#"{{"action":"schedule","hours":"{hours}"}}"#);
        assert_eq!(send(&body), 409, "{hours}");
    }
    assert_eq!(send(r#"{"action":"schedule","every_days":30}"#), 200);
    assert_eq!(now()["hours"]["to"], "06:30");
    assert_eq!(send(r#"{"action":"schedule","hours":"any"}"#), 200);
    assert!(now()["hours"].is_null());
    assert_eq!(now()["every_days"], 30);
}

/// A disk is erased only if its name is given twice, and never one that is
/// in use.
#[test]
fn erasing_a_disk() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/erase.js")).status, 200);
    let (cookie, csrf) = login(&app);
    let send = |body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/disk/erase", body)
        })
    };
    let twice = |disk: &str| format!(r#"{{"disk":"{disk}","confirm":"{disk}"}}"#);
    let contents = |path: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            ..get("/api/disks")
        });
        let disks = json(&r)["disks"].as_array().unwrap().clone();
        let disk = disks.into_iter().find(|d| d["path"] == path).unwrap();
        disk["contents"]["kind"].as_str().unwrap().to_string()
    };
    assert_eq!(
        app.respond(&post("/api/disk/erase", &twice("/dev/sdi")))
            .status,
        401
    );
    assert_eq!(send(r#"{"disk":"/dev/sdi"}"#).status, 400);
    let other = r#"{"disk":"/dev/sdi","confirm":"/dev/sdj"}"#;
    assert_eq!(send(other).status, 409);
    assert_eq!(contents("/dev/sdi"), "data");
    // In use, in the array, unreadable, blank, not there.
    for disk in [
        "/dev/nvme0n1",
        "/dev/sdc",
        "/dev/sde",
        "/dev/sdg",
        "/dev/x",
        "P",
        "disk4",
        "disk3",
    ] {
        assert_eq!(send(&twice(disk)).status, 409, "{disk}");
    }
    // Another disk has the name by now.
    let gone = r#"{"disk":"/dev/sdi","confirm":"/dev/sdi","serial":"DEMO1"}"#;
    let r = send(gone);
    assert_eq!(r.status, 409);
    let why = json(&r)["error"].as_str().unwrap().to_string();
    assert!(
        why.contains("another disk now (Demo HDD 4TB, DEMOSDI4)"),
        "{why}"
    );
    let same = gone.replace("DEMO1", "DEMOSDI4");
    assert_eq!(send(&same).status, 200);
    assert_eq!(contents("/dev/sdi"), "blank");
    // A filesystem goes, and another is made.
    let fs = || {
        let s = json(&get_in(&app, "/api/status"));
        s["status"]["devices"][1]["filesystem"].clone()
    };
    assert_eq!(fs(), "btrfs");
    assert_eq!(send(&twice("disk2")).status, 200);
    assert!(fs().is_null());
    demo.format("disk2", "ext4", false, None).unwrap();
    assert_eq!(fs(), "ext4");
}

/// A data disk uses more of its own disk once that is ready and the array
/// was started again.
#[test]
fn growing_a_disk() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/grow.js")).status, 200);
    assert_eq!(app.respond(&get("/api/grow")).status, 405);
    let (cookie, csrf) = login(&app);
    let send = |body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/grow", body)
        })
    };
    let now = || json(&get_in(&app, "/api/status"))["status"].clone();
    let body = r#"{"member":"disk 4"}"#;
    assert_eq!(app.respond(&post("/api/grow", body)).status, 401);
    assert_eq!(send("{}").status, 400);
    assert_eq!(now()["room"][0]["member"], "disk 4");
    assert_eq!(send(r#"{"member":"disk 1"}"#).status, 409);
    assert_eq!(
        send(r#"{"member":"disk 4","cancel":true}"#).status,
        409,
        "not begun"
    );
    assert_eq!(send(body).status, 200);
    assert!(now()["room"].is_null());
    assert_eq!(now()["growing"][0]["ready"], false);
    assert_eq!(send(r#"{"member":"disk 4","cancel":true}"#).status, 200);
    assert!(now()["growing"].is_null());
}

/// A disk is taken out only once it is empty, and then it is gone.
#[test]
fn taking_a_disk_out() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let send = |body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/take-out", body)
        })
    };
    assert_eq!(
        app.respond(&post("/api/take-out", r#"{"disk":"disk3"}"#))
            .status,
        401
    );
    assert_eq!(app.respond(&get("/api/take-out")).status, 405);
    assert_eq!(send("{}").status, 400);
    let error = |body: &str| json(&send(body))["error"].as_str().unwrap().to_string();
    assert!(error(r#"{"disk":"disk3"}"#).contains("was not emptied"));
    assert!(error(r#"{"disk":"disk1"}"#).contains("disk 3 is missing"));
    assert!(error(r#"{"disk":"P"}"#).contains("not a data disk"));
}

/// Docker's images: listed with who uses them, removed when nobody does.
#[test]
fn docker_images() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/docker/images")).status, 401);
    let (cookie, csrf) = login(&app);
    let send = |url: &'static str, body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(url, body)
        })
    };
    let list = || json(&get_in(&app, "/api/docker/images"))["images"].clone();
    let before = list();
    let images = before["images"].as_array().unwrap().clone();
    let of = |used: bool| {
        images
            .iter()
            .find(|i| i["containers"].as_array().unwrap().is_empty() != used)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let remove = |id: &str| send("/api/docker/image/remove", &format!(r#"{{"id":"{id}"}}"#));
    let r = remove(&of(true));
    assert_eq!(r.status, 409);
    assert!(json(&r)["error"].as_str().unwrap().contains("is used by"));
    assert_eq!(remove(&of(false)).status, 200);
    assert_eq!(send("/api/docker/image/remove", "{}").status, 400);
    // Those updates left first, then all without a container.
    let nameless = |l: &Value| {
        let all = l["images"].as_array().unwrap();
        all.iter()
            .filter(|i| i["tags"].as_array().unwrap().is_empty())
            .count()
    };
    assert_eq!(nameless(&list()), 2);
    assert_eq!(send("/api/docker/images/prune", "{}").status, 200);
    assert_eq!(nameless(&list()), 0);
    assert!(list()["unused_bytes"].as_u64().unwrap() > 0);
    let r = send("/api/docker/images/prune", r#"{"all":true}"#);
    assert!(json(&r)["done"].as_str().unwrap().contains("given back"));
    assert_eq!(list()["unused_bytes"], 0);
}

/// A console in a container is this login's, and apart from the server's.
#[test]
fn container_console() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let open = |body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/console/open", body)
        })
    };
    let r = open(r#"{"cols":80,"rows":24,"container":"hello"}"#);
    assert_eq!(r.status, 409);
    assert!(
        json(&r)["error"]
            .as_str()
            .unwrap()
            .contains("is not running")
    );
    assert_eq!(
        open(r#"{"cols":80,"rows":24,"container":"--privileged"}"#).status,
        409
    );
    let r = open(r#"{"cols":80,"rows":24,"container":"media-jellyfin-1","root":true}"#);
    assert_eq!(r.status, 200, "{:?}", json(&r));
    let id = json(&r)["id"].as_str().unwrap().to_string();
    let all = json(&app.respond(&HttpRequest {
        cookie: Some(&cookie),
        ..get("/api/console")
    }));
    assert_eq!(all["consoles"].as_array().unwrap().len(), 0);
    assert_eq!(all["containers"][0]["id"], id.as_str());
    assert_eq!(all["containers"][0]["name"], "media-jellyfin-1");
    assert_eq!(all["containers"][0]["root"], true);
    // Another login sees none of it.
    let others = json(&get_in(&app, "/api/console"));
    assert_eq!(others["containers"].as_array().unwrap().len(), 0);
}

/// The unit of temperatures is a preference, off until chosen.
#[test]
fn fahrenheit() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let prefs = || json(&get_in(&app, "/api/prefs"))["prefs"].clone();
    let mut p = prefs();
    assert_eq!(p["fahrenheit"], false);
    p["fahrenheit"] = true.into();
    let body = p.to_string();
    let r = app.respond(&HttpRequest {
        cookie: Some(&cookie),
        csrf: Some(&csrf),
        ..post("/api/prefs", &body)
    });
    assert_eq!(r.status, 200, "{:?}", json(&r));
    assert_eq!(prefs()["fahrenheit"], true);
}

/// Tailscale: seen and changed by whoever is logged in only.
#[test]
fn remote_access() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/tailscale")).status, 401);
    let (cookie, csrf) = login(&app);
    let send = |path: &str, body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, body)
        });
        (r.status, json(&r))
    };
    let state = || json(&get_in(&app, "/api/tailscale"))["tailscale"]["state"].clone();
    assert_eq!(state(), "off");
    assert_eq!(send("/api/tailscale/login", "{}").0, 409);
    assert_eq!(
        send("/api/tailscale", r#"{"enabled":true,"routes":["x"]}"#).0,
        409
    );
    assert_eq!(send("/api/tailscale", r#"{"enabled":7}"#).0, 400);
    let on = r#"{"enabled":true,"routes":["192.168.1.0/24"]}"#;
    assert_eq!(send("/api/tailscale", on).0, 200);
    assert_eq!(state(), "login");
    assert_eq!(send("/api/tailscale/login", r#"{"key":"tskey-x"}"#).0, 200);
    assert_eq!(state(), "on");
    assert_eq!(send("/api/tailscale/logout", "{}").0, 200);
    assert_eq!(state(), "login");
}

/// A backup of the settings is only taken from who is logged in.
#[test]
fn an_uploaded_backup() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let upload = |cookie: Option<&str>, csrf: Option<&str>| {
        let req = HttpRequest {
            cookie,
            csrf,
            ..post(crate::STICK_UPLOAD_PATH, "")
        };
        app.upload_checks(&req).err().map(|r| r.status)
    };
    assert_eq!(upload(None, None), Some(401));
    let (cookie, csrf) = login(&app);
    assert_eq!(upload(Some(&cookie), None), Some(403));
    assert_eq!(upload(Some(&cookie), Some(&csrf)), None);
}

/// Checksums: seen and compared by whoever is logged in only.
#[test]
fn checksums() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/checksums")).status, 401);
    assert_eq!(app.respond(&post("/api/checksums", "{}")).status, 401);
    let (cookie, csrf) = login(&app);
    let send = |body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/checksums", body)
        })
        .status
    };
    let sums = || json(&get_in(&app, "/api/checksums"))["checksums"].clone();
    assert_eq!(sums()["every_days"], 90);
    assert_eq!(sums()["damaged"][0]["wrong"], "changed");
    assert_eq!(send(r#"{"action":"pause"}"#), 409);
    assert_eq!(send(r#"{"action":"start"}"#), 200);
    assert_eq!(sums()["running"]["disk"], 0);
    assert_eq!(send(r#"{"action":"cancel"}"#), 200);
    assert_eq!(send(r#"{"action":"schedule","every_days":30}"#), 200);
    assert_eq!(sums()["every_days"], 30);
    let accept = r#"{"action":"accept","path":"/mnt/disk2/photos/2019/lake.jpg"}"#;
    assert_eq!(send(accept), 200);
    assert_eq!(send(accept), 409);
    assert!(sums()["damaged"].is_null());
    // A parity check that found something names the files.
    let status = json(&get_in(&app, "/api/status"));
    let history = &status["status"]["parity_check"]["history"];
    assert_eq!(history[1]["files"]["files"][0]["sure"], true);
}

/// SAS cards: seen and updated by whoever is logged in only, with the array
/// stopped.
#[test]
fn sas_cards() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/sas")).status, 401);
    for path in ["/api/sas/take", "/api/sas/remove", "/api/sas/update"] {
        assert_eq!(app.respond(&post(path, "{}")).status, 401, "{path}");
    }
    let (cookie, csrf) = login(&app);
    let send = |path: &str, body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, body)
        });
        (r.status, json(&r))
    };
    let sas = || json(&get_in(&app, "/api/sas"))["sas"].clone();
    assert_eq!(sas()["cards"][0]["chip"], "SAS2008");
    assert_eq!(send("/api/sas/take", r#"{"folder":"/etc"}"#).0, 409);
    assert_eq!(
        send("/api/sas/take", r#"{"folder":"/mnt/user/media/sas"}"#).0,
        200
    );
    assert_eq!(sas()["files"][0]["mode"], "IT");
    let update = r#"{"slot":"0000:01:00.0","firmware":"2118it.bin"}"#;
    let (status, body) = send("/api/sas/update", update);
    assert_eq!(status, 409);
    assert!(body["error"].as_str().unwrap().contains("array is started"));
    assert_eq!(send("/api/stop", "{}").0, 200);
    assert_eq!(send("/api/sas/update", update).0, 200);
    assert_eq!(sas()["update"]["running"], true);
    assert_eq!(send("/api/sas/remove", r#"{"name":"sas2flash"}"#).0, 200);
    assert_eq!(sas()["files"].as_array().unwrap().len(), 2);
}

/// A UPS: seen and changed by whoever is logged in only.
#[test]
fn a_ups() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/ups")).status, 401);
    assert_eq!(app.respond(&post("/api/ups", "{}")).status, 401);
    let (cookie, csrf) = login(&app);
    let send = |body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post("/api/ups", body)
        });
        (r.status, json(&r))
    };
    let ups = || json(&get_in(&app, "/api/ups"))["ups"].clone();
    assert_eq!(ups()["state"], "off");
    assert_eq!(send(r#"{"enabled":7}"#).0, 400);
    assert_eq!(send(r#"{"enabled":true,"below_percent":1}"#).0, 409);
    assert_eq!(
        send(r#"{"enabled":true,"source":"network","host":"x y"}"#).0,
        409
    );
    assert_eq!(send(r#"{"enabled":true,"below_percent":50}"#).0, 200);
    assert_eq!(ups()["state"], "mains");
    assert_eq!(ups()["settings"]["below_percent"], 50);
    assert_eq!(ups()["settings"]["below_minutes"], 5);
    assert_eq!(send(r#"{"enabled":false}"#).0, 200);
    assert_eq!(ups()["state"], "off");
}

/// What containers and machines take: for whoever is logged in only.
#[test]
fn usage_of_containers_and_machines() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/usage")).status, 401);
    let (cookie, csrf) = login(&app);
    let send = |path: &str, body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, body)
        })
        .status
    };
    let usage = || json(&get_in(&app, "/api/usage"))["usage"].clone();
    let count = |of: &str| usage()[of].as_object().unwrap().len();
    let (containers, machines) = (count("containers"), count("machines"));
    assert!(containers > 0);
    assert!(usage()["machines"]["homeassistant"]["memory"].as_u64() > Some(1 << 20));
    let stop = r#"{"name":"homeassistant","action":"force-off"}"#;
    assert_eq!(send("/api/vms/action", stop), 200);
    assert_eq!(count("machines"), machines - 1);
    // Without the array neither runs.
    assert_eq!(send("/api/stop", "{}"), 200);
    assert_eq!((count("containers"), count("machines")), (0, 0));
}

/// The charts' values: for whoever is logged in only.
#[test]
fn history_of_the_server() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/history?range=hour")).status, 401);
    let (cookie, csrf) = login(&app);
    let history = |range: &str| {
        let answer = get_in(&app, &format!("/api/history?range={range}"));
        (answer.status, json(&answer)["history"].clone())
    };
    for (range, seconds) in [("hour", 3600), ("day", 86_400)] {
        let (status, h) = history(range);
        assert_eq!(status, 200);
        let number = |v: &Value| v.as_u64().unwrap();
        assert_eq!(number(&h["step"]) * number(&h["slots"]), seconds);
        assert!(number(&h["now"]["memory"]) < number(&h["memory_total"]));
        for of in ["cpu", "memory", "received", "sent", "read", "written"] {
            assert_eq!(h["values"][of].as_array().unwrap().len(), 360, "{of}");
        }
        assert!(h["now"]["read"].is_u64());
    }
    assert_eq!(history("year").0, 400);
    // The disks are not counted while the array is stopped.
    let stopped = app.respond(&HttpRequest {
        cookie: Some(&cookie),
        csrf: Some(&csrf),
        ..post("/api/stop", "{}")
    });
    assert_eq!(stopped.status, 200);
    assert_eq!(history("hour").1["now"]["read"], Value::Null);
}

/// File transfers: for whoever is logged in only, checked, and never with a
/// password in a connection that is kept.
#[test]
fn file_transfers() {
    let demo = Demo::new();
    let app = app(&demo, true);
    assert_eq!(app.respond(&get("/api/transfers")).status, 401);
    let (cookie, csrf) = login(&app);
    let send = |path: &str, body: &str| {
        let r = app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            ..post(path, body)
        });
        (r.status, json(&r))
    };
    let remote = r#"{"protocol":"smb","host":"old-nas","user":"me"}"#;
    let list = |password: &str| {
        send(
            "/api/transfers/list",
            &format!(r#"{{"remote":{remote},"password":"{password}","path":""}}"#),
        )
    };
    assert_eq!(list("wrong").0, 409);
    assert_eq!(list("x").1["entries"][0]["name"], "media");
    let bad = r#"{"remote":{"protocol":"gopher","host":"x"},"path":""}"#;
    assert_eq!(send("/api/transfers/list", bad).0, 400);
    let kept = r#"{"name":"Old","protocol":"smb","host":"old-nas","user":"me","path":"","password":"secret"}"#;
    assert_eq!(send("/api/transfers/save", kept).0, 200);
    let info = json(&get_in(&app, "/api/transfers"));
    assert_eq!(info["transfers"]["connections"][0]["name"], "Old");
    assert!(!info.to_string().contains("secret"));
    let start = |names: &str| {
        send(
            "/api/transfers/start",
            &format!(
                r#"{{"remote":{remote},"direction":"get","remote_path":"media","place":"share/media","path":"","names":{names}}}"#
            ),
        )
    };
    assert_eq!(start("[]").0, 409);
    assert_eq!(start(r#"["../x"]"#).0, 409);
    assert_eq!(start(r#"["films"]"#).0, 200);
    let jobs = json(&get_in(&app, "/api/files/jobs"));
    assert_eq!(jobs["jobs"][0]["kind"], "transfer");
    assert_eq!(send("/api/transfers/forget", r#"{"name":"Old"}"#).0, 200);
}

/// Nobody shuts themselves out with the allowlists.
#[test]
fn the_allowlists_keep_who_sets_them() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let (cookie, csrf) = login(&app);
    let send = |from: &str, body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&cookie),
            csrf: Some(&csrf),
            remote: Some(format!("{from}:40000").parse().unwrap()),
            ..post("/api/allowlist", body)
        })
    };
    let on = r#"{"enabled":true,"open":[],"networks":[]}"#;
    assert_eq!(send("192.168.1.9", on).status, 200);
    // Through the network the server is in, with a public address.
    assert_eq!(send("[2001:db8:12:34::9]", on).status, 200);
    let r = send("[::ffff:203.0.113.9]", on);
    assert_eq!(r.status, 409);
    assert!(json(&r)["error"].as_str().unwrap().contains("203.0.113.9"));
    for body in [
        r#"{"enabled":true,"open":["web"],"networks":[]}"#,
        r#"{"enabled":true,"open":[],"networks":["203.0.113.0/24"]}"#,
        r#"{"enabled":false,"open":[],"networks":[]}"#,
    ] {
        assert_eq!(send("203.0.113.9", body).status, 200, "{body}");
    }
    let bad = r#"{"enabled":true,"open":[],"networks":["0.0.0.0/0"]}"#;
    assert_eq!(send("192.168.1.9", bad).status, 400);
}

/// The demo gives people logins too, though it keeps no file, and only its
/// own login stays as it is.
#[test]
fn people_in_the_demo() {
    let demo = Demo::new();
    let app = app(&demo, true);
    let admin = login(&app);
    let send = |who: &(String, String), url: &str, body: &str| {
        app.respond(&HttpRequest {
            cookie: Some(&who.0),
            csrf: Some(&who.1),
            ..post(url, body)
        })
    };
    let give = r#"{"name":"bob","role":"user","password":"bobs own"}"#;
    assert_eq!(send(&admin, "/api/user/web", give).status, 200);
    let r = app.respond(&post(
        "/api/login",
        r#"{"name":"bob","password":"bobs own"}"#,
    ));
    let cookie = r.set_cookie.clone().unwrap();
    let csrf = json(&r)["csrf"].as_str().unwrap().to_owned();
    let bob = (cookie.split(';').next().unwrap().to_string(), csrf);
    let new = r#"{"current":"bobs own","new":"bobs new one"}"#;
    assert_eq!(send(&bob, "/api/password", new).status, 200);
    let body = json!({ "current": PASSWORD, "new": "another one" }).to_string();
    assert_ne!(send(&admin, "/api/password", &body).status, 200);
    login(&app);
    let off = r#"{"name":"bob","role":"off"}"#;
    assert_eq!(send(&admin, "/api/user/web", off).status, 200);
    assert_eq!(send(&bob, "/api/logout", "{}").status, 401);
}

/// Logins with a name: each does what its role may, and nothing else.
#[test]
fn people_with_a_login() {
    let demo = Demo::new();
    let dir = std::env::temp_dir().join(format!("paritas-people-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("web-password");
    std::fs::write(&file, hash_password(PASSWORD).unwrap()).unwrap();
    let app = App::new(
        &demo,
        Auth::new(PasswordSource::File(file)),
        true,
        false,
        false,
    );
    let send = |who: &(String, String), url: &str, body: Option<&str>| -> Reply {
        let base = match body {
            Some(body) => post(url, body),
            None => get(url),
        };
        app.respond(&HttpRequest {
            cookie: Some(&who.0),
            csrf: Some(&who.1),
            ..base
        })
    };
    let log_in = |name: &str, password: &str| -> Result<(String, String), u16> {
        let body = json!({ "name": name, "password": password }).to_string();
        let r = app.respond(&post("/api/login", &body));
        if r.status != 200 {
            return Err(r.status);
        }
        let cookie = r.set_cookie.clone().unwrap();
        let csrf = json(&r)["csrf"].as_str().unwrap().to_owned();
        Ok((cookie.split(';').next().unwrap().into(), csrf))
    };
    let admin = login(&app);
    let session = json(&send(&admin, "/api/session", None));
    assert_eq!(session["role"], "administrator");
    assert_eq!(session["user"], Value::Null);

    // Only Paritas users, with a password that is long enough.
    let give = |body: &str| send(&admin, "/api/user/web", Some(body)).status;
    assert_eq!(
        give(r#"{"name":"nobody","role":"user","password":"long enough"}"#),
        404
    );
    assert_ne!(give(r#"{"name":"bob","role":"user"}"#), 200);
    assert_ne!(
        give(r#"{"name":"bob","role":"user","password":"short"}"#),
        200
    );
    assert_eq!(
        give(r#"{"name":"bob","role":"king","password":"long enough"}"#),
        400
    );
    assert_eq!(log_in("bob", "long enough"), Err(401));
    assert_eq!(
        send(
            &admin,
            "/api/user/add",
            Some(r#"{"name":"carl","password":"smb pass"}"#)
        )
        .status,
        200
    );
    for (name, role) in [("alice", "viewer"), ("bob", "user"), ("carl", "user")] {
        let body = json!({ "name": name, "role": role, "password": format!("{name}s own") });
        assert_eq!(give(&body.to_string()), 200, "{name}");
    }
    assert_eq!(log_in("bob", PASSWORD), Err(401), "not the web password");
    let viewer = log_in("alice", "alices own").unwrap();
    let bob = log_in("bob", "bobs own").unwrap();
    let carl = log_in("carl", "carls own").unwrap();
    let me = json(&send(&bob, "/api/session", None));
    assert_eq!((&me["user"], &me["role"]), (&json!("bob"), &json!("user")));

    // Every request there is, as its source names them: refused at the gate
    // unless the role may send it.
    let source = include_str!("lib.rs");
    let mut paths: Vec<&str> = source
        .split('"')
        .filter(|s| s.starts_with("/api/") && !s.contains(['`', ' ', '\n']))
        .collect();
    paths.sort();
    paths.dedup();
    let open = ["/api/session", "/api/login", "/api/setup"];
    assert!(paths.len() > 150, "{}", paths.len());
    for path in paths {
        for (who, role) in [(&viewer, Role::Viewer), (&bob, Role::User)] {
            if !may(role, false, path) && !open.contains(&path) {
                assert_eq!(send(who, path, None).status, 403, "{role:?} {path}");
            }
            if !may(role, true, path) && !open.contains(&path) {
                assert_eq!(send(who, path, Some("{}")).status, 403, "{role:?} {path}");
            }
        }
    }
    assert_eq!(send(&viewer, "/api/status", None).status, 200);
    assert_eq!(send(&viewer, "/api/disk/disk1", None).status, 200);

    // The files of the shares they may use over SMB: bob writes media, carl
    // reads it, and neither knows of backup, of a disk, or of a share that is
    // not shared.
    let places = |who| -> Vec<(String, bool)> {
        json(&send(who, "/api/files/roots", None))["roots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["place"].as_str().unwrap().into(),
                    r["read_only"].as_bool().unwrap_or(false),
                )
            })
            .collect()
    };
    assert_eq!(places(&bob), [("share/media".to_string(), false)]);
    assert_eq!(places(&carl), [("share/media".to_string(), true)]);
    let list =
        |who, place: &str| send(who, &format!("/api/files/list?place={place}&path="), None).status;
    for who in [&bob, &carl] {
        assert_eq!(list(who, "share%2Fmedia"), 200);
        for other in [
            "share%2Fbackup",
            "share%2Fisos",
            "disk%2F1",
            "unassigned%2FOLD_LAPTOP",
            "share%2Fmedia%2F..%2Fbackup",
            "share%2F",
            "",
        ] {
            assert_eq!(list(who, other), 403, "{other}");
        }
        assert_eq!(send(who, "/api/files/list", None).status, 400);
        // The first of two places does not hide the second.
        let two = "/api/files/list?place=share%2Fmedia&place=share%2Fbackup&path=";
        let r = send(who, two, None);
        assert_eq!(
            json(&r)["entries"],
            json(&send(
                who,
                "/api/files/list?place=share%2Fmedia&path=",
                None
            ))["entries"]
        );
    }
    let folder = |who, place: &str, name: &str| {
        let body = json!({ "place": place, "path": "", "name": name }).to_string();
        send(who, "/api/files/folder", Some(&body)).status
    };
    assert_eq!(folder(&bob, "share/media", "bobs"), 200);
    assert_eq!(folder(&bob, "share/backup", "bobs"), 403);
    assert_eq!(folder(&carl, "share/media", "carls"), 403);

    // Copies and moves: both ends count.
    let op = |who, kind: &str, from: &str, to: Option<&str>| {
        let op = json!({
            "kind": kind, "place": from, "items": ["readme.txt"],
            "to_place": to, "to_path": "bobs", "conflict": "keep-both", "by": "alice",
        });
        send(who, "/api/files/op", Some(&json!({ "op": op }).to_string())).status
    };
    assert_eq!(op(&bob, "copy", "share/media", Some("share/backup")), 403);
    assert_eq!(op(&bob, "copy", "share/backup", Some("share/media")), 403);
    assert_eq!(op(&bob, "move", "disk/1", Some("share/media")), 403);
    assert_eq!(op(&bob, "write", "share/media", None), 403);
    assert_eq!(op(&carl, "copy", "share/media", None), 403);
    assert_eq!(op(&carl, "delete", "share/media", None), 403);
    assert_eq!(op(&bob, "copy", "share/media", None), 200);

    // A job is its owner's, whatever the request said, and nobody else's but
    // the administrator's.
    let jobs = |who| {
        json(&send(who, "/api/files/jobs", None))["jobs"]
            .as_array()
            .unwrap()
            .clone()
    };
    let mine = jobs(&bob);
    assert!(
        !mine.is_empty() && mine.iter().all(|j| j["by"] == "bob"),
        "{mine:?}"
    );
    assert!(jobs(&carl).is_empty());
    assert!(jobs(&admin).len() >= mine.len());
    let id = json!({ "id": mine[0]["id"] }).to_string();
    assert_eq!(send(&carl, "/api/files/undo", Some(&id)).status, 404);
    assert_eq!(send(&carl, "/api/files/cancel", Some(&id)).status, 404);

    // They undo what they did, a deletion and a renaming too, and not after
    // they may no longer change the share.
    let latest = |who| json!({ "id": jobs(who)[0]["id"] }).to_string();
    assert_eq!(op(&bob, "delete", "share/media", None), 200);
    assert_eq!(jobs(&bob)[0]["kind"], "delete");
    assert_eq!(
        send(&bob, "/api/files/undo", Some(&latest(&bob))).status,
        200
    );
    assert_eq!(jobs(&bob)[0]["message"], "undone");
    let rename = r#"{"place":"share/media","path":"bobs","name":"bobs things"}"#;
    assert_eq!(send(&bob, "/api/files/rename", Some(rename)).status, 200);
    assert_eq!(jobs(&bob)[0]["kind"], "rename");
    assert_eq!(
        send(&bob, "/api/files/undo", Some(&latest(&bob))).status,
        200
    );

    // Their own folder, once users have one; nobody else's.
    assert_eq!(folder(&bob, "own/backup/bob", "x"), 403);
    let shares = r#"{"share":"backup"}"#;
    assert_eq!(send(&admin, "/api/user/shares", Some(shares)).status, 200);
    assert_eq!(
        places(&bob),
        [
            ("own/backup/bob".to_string(), false),
            ("share/media".to_string(), false)
        ]
    );
    assert_eq!(folder(&bob, "own/backup/bob", "x"), 200);
    for other in ["own/backup/carl", "own/media/bob", "own/backup/bob/x"] {
        assert_eq!(folder(&bob, other, "x"), 403, "{other}");
    }
    assert_eq!(folder(&bob, "share/backup", "x"), 403);

    // Uploads are checked before their body is read.
    let upload = |who: &(String, String), place: &str| {
        let url = format!("/api/files/upload?place={place}&path=&name=x.txt&size=1");
        app.file_upload_start(
            &HttpRequest {
                cookie: Some(&who.0),
                csrf: Some(&who.1),
                ..post(&url, "")
            },
            1,
        )
        .err()
        .map(|r| r.status)
    };
    assert_eq!(upload(&carl, "share%2Fmedia"), Some(403));
    assert_eq!(upload(&bob, "share%2Fbackup"), Some(403));
    assert_ne!(upload(&bob, "share%2Fmedia"), Some(403));
    assert_eq!(upload(&viewer, "share%2Fmedia"), Some(403));

    // Their own password, which ends no other login; not the administrator's.
    let bob2 = log_in("bob", "bobs own").unwrap();
    let new = r#"{"current":"bobs own","new":"bobs new one"}"#;
    assert_eq!(send(&bob, "/api/password", Some(new)).status, 200);
    assert_eq!(json(&send(&bob2, "/api/session", None))["logged_in"], false);
    for who in [&admin, &bob, &carl, &viewer] {
        assert_eq!(json(&send(who, "/api/session", None))["logged_in"], true);
    }
    assert_eq!(log_in("bob", "bobs own"), Err(401));
    login(&app);

    // Another role takes effect, and a login taken away ends at once; one of
    // a user removed does not come back with the name.
    assert_eq!(give(r#"{"name":"alice","role":"user"}"#), 200);
    let r = send(&viewer, "/api/session", None);
    assert_eq!(json(&r)["logged_in"], false);
    assert_eq!(give(r#"{"name":"carl","role":"off"}"#), 200);
    assert_eq!(send(&carl, "/api/files/roots", None).status, 401);
    let users = json(&send(&admin, "/api/users", None));
    assert_eq!(users["web"].as_array().unwrap().len(), 2);
    assert!(!users.to_string().contains("argon2"));
    let name = r#"{"name":"bob"}"#;
    assert_eq!(send(&admin, "/api/user/remove", Some(name)).status, 200);
    assert_eq!(json(&send(&bob, "/api/session", None))["logged_in"], false);
    assert_eq!(log_in("bob", "bobs new one"), Err(401));
    std::fs::remove_dir_all(&dir).unwrap();
}
