//! The diagnostics report (Settings › Diagnostics, `paritas diagnostics`):
//! what the server says through the backend, and what the system says
//! (hardware, services, logs), redacted by [`paritasd::diagnostics`].

use crate::backend::Backend;
use paritasd::diagnostics::Report;
use serde_json::{Value, json};

/// An answer as JSON (serde is not a dependency of this crate by name).
macro_rules! value {
    ($r:expr) => {
        $r.and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string()))
    };
}

/// The most recent notifications in the report.
const NOTIFICATIONS: usize = 30;

/// The report, as text, made now, without `words`.
pub fn report(backend: &dyn Backend, words: &[String]) -> String {
    let made = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    report_at(backend, made, words)
}

/// The report, as made at `made` (seconds since 1970).
pub fn report_at(backend: &dyn Backend, made: u64, words: &[String]) -> String {
    let mut r = Report::new(env!("CARGO_PKG_VERSION"), made, backend.diagnostics_local());
    r.hide(words);
    match backend.status() {
        Ok(Some(status)) => r.server("Array (running)", value!(Ok::<_, String>(status))),
        Ok(None) => match backend.stopped() {
            Ok(Some(stopped)) => r.server("Array (stopped)", value!(Ok::<_, String>(stopped))),
            Ok(None) => r.server("Array", Err("paritas serve is not running".into())),
            Err(why) => r.server("Array", Err(why)),
        },
        Err(why) => r.server("Array", Err(why)),
    }
    r.server("Disks outside the array", value!(backend.disks()));
    r.server(
        "Shares",
        match backend.shares() {
            Ok(Some(shares)) => value!(Ok::<_, String>(shares)),
            Ok(None) => Err("the array is not running".into()),
            Err(why) => Err(why),
        },
    );
    // Users: how many; their names are hidden wherever they appear.
    let users = match backend.users() {
        Ok(users) => {
            for u in &users {
                r.know("user", u);
            }
            Ok(json!({ "count": users.len() }))
        }
        Err(why) => Err(why),
    };
    r.server("Users", users);
    // Shares of other computers: how many, and how they are.
    if let Ok(remotes) = backend.remotes() {
        let mut states = Vec::new();
        for s in &remotes.shares {
            let of = &s.settings;
            // As a list of mounts has a name with a space in it, too.
            for name in [&of.name, &of.share] {
                r.know("name", name);
                r.know("name", &name.replace(' ', "\\x20"));
                r.know("name", &name.replace(' ', "\\040"));
            }
            for folder in of.folder.split('/').filter(|f| !f.is_empty()) {
                r.know("name", folder);
            }
            r.know("host", &of.host);
            r.know("user", &of.user);
            r.know("user", &of.domain);
            states.push(json!({
                "state": s.state, "read_only": of.read_only, "automatic": of.automatic,
                "encrypt": of.encrypt, "version": of.version, "error": s.error,
            }));
        }
        r.server("Shares of other computers", Ok(json!(states)));
    }
    r.server("System settings", value!(backend.system()));
    r.server("Update", value!(backend.update()));
    r.server("USB stick", value!(backend.stick()));
    r.server("Docker", value!(backend.docker()));
    r.server("Notification settings", value!(backend.notify_settings()));
    r.server(
        "Recent notifications",
        backend.notifications().and_then(|list| {
            let mut v = serde_json::to_value(list).map_err(|e| e.to_string())?;
            if let Some(items) = v.get_mut("notifications").and_then(Value::as_array_mut) {
                items.truncate(NOTIFICATIONS);
            }
            Ok(v)
        }),
    );
    r.finish()
}
