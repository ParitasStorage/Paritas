//! What each login may do: every request passes [`App::gate`] before it is
//! answered. The rules are in [`paritasd::web_users`]; here they are held
//! against a request, and for someone with files only, against the share it
//! names too.

use crate::auth::{self, Seen};
use crate::{App, HttpRequest, Reply, log, param, query, session_cookie};
use paritasd::files::{FileJob, FileOp, FileRoot, Loc, OpKind, UndoStep, own_folder};
use paritasd::web_users::{Access, Role, allowed, may, share_access};
use serde_json::{Value, json};

/// Requests anyone may send, logged in or not.
const OPEN: [&str; 3] = ["/api/session", "/api/login", "/api/setup"];

impl App<'_> {
    /// The live session of `req`, whatever it may do.
    pub(crate) fn seen(&self, req: &HttpRequest) -> Option<Seen> {
        if !self.logins_allowed() {
            return None;
        }
        self.auth
            .session_seen(req.cookie.and_then(session_cookie)?, !req.background)
    }

    /// Whether whoever is logged in may send `req`: whose session it is, or
    /// `None` without one, which each request refuses for itself. `body` is a
    /// POST's.
    pub(crate) fn gate(
        &self,
        req: &HttpRequest,
        path: &str,
        body: &Value,
    ) -> Result<Option<Seen>, Reply> {
        if !path.starts_with("/api/") || OPEN.contains(&path) {
            return Ok(None);
        }
        let Some(seen) = self.seen(req) else {
            return Ok(None);
        };
        let change = !matches!(req.method, "GET" | "HEAD");
        if !may(seen.role, change, path) {
            return Err(Reply::error(403, "your login may not do this"));
        }
        if seen.role == Role::User
            && let Some(name) = &seen.who
            && path.starts_with("/api/files/")
        {
            self.files_allowed(name, req, path, change, body)?;
        }
        Ok(Some(seen))
    }

    /// What `name` may do in `place`: in a share, as over SMB; nowhere else.
    /// What cannot be found out is refused.
    fn access(&self, name: &str, place: &str) -> Access {
        if let Some((share, user)) = own_folder(place) {
            return if user == name && self.own_share(name).as_deref() == Some(share) {
                Access::Write
            } else {
                Access::None
            };
        }
        let Some(share) = place.strip_prefix("share/") else {
            return Access::None;
        };
        let Ok(Some(shares)) = self.backend.shares() else {
            return Access::None;
        };
        shares
            .iter()
            .find(|s| s.config.name == share)
            .map_or(Access::None, |s| share_access(&s.config.smb, name))
    }

    /// The share holding `name`'s own folder, if users have one, and they do:
    /// not if a share has their name.
    fn own_share(&self, name: &str) -> Option<String> {
        let share = self.backend.user_shares().ok()??;
        let shares = self.backend.shares().ok()??;
        let taken = shares
            .iter()
            .any(|s| s.config.name.eq_ignore_ascii_case(name));
        (!taken && shares.iter().any(|s| s.config.name == share)).then_some(share)
    }

    fn needs(&self, name: &str, place: &str, needed: Access) -> Result<(), Reply> {
        let has = self.access(name, place);
        if has >= needed {
            return Ok(());
        }
        Err(Reply::error(
            403,
            if has == Access::None {
                "there is no such share for you"
            } else {
                "you may read this share, not change it"
            },
        ))
    }

    /// Checks a request about files for the places it names.
    fn files_allowed(
        &self,
        name: &str,
        req: &HttpRequest,
        path: &str,
        change: bool,
        body: &Value,
    ) -> Result<(), Reply> {
        let q = query(req.url);
        let asked = |key: &str| param(&q, key).ok_or_else(|| Reply::error(400, "give place"));
        match (path, change) {
            // Shown as far as they are this person's: see below.
            ("/api/files/roots" | "/api/files/jobs", false) => Ok(()),
            ("/api/files/list" | "/api/files/download" | "/api/files/zip", false) => {
                self.needs(name, asked("place")?, Access::Read)
            }
            // An upload: started (its body is not read yet), or asked after.
            ("/api/files/upload", _) => self.needs(name, asked("place")?, Access::Write),
            ("/api/files/folder" | "/api/files/rename" | "/api/files/upload/abort", true) => {
                let place = body["place"]
                    .as_str()
                    .ok_or_else(|| Reply::error(400, "give place"))?;
                self.needs(name, place, Access::Write)
            }
            ("/api/files/op", true) => {
                let op: FileOp = serde_json::from_value(body["op"].clone())
                    .map_err(|e| Reply::error(400, &format!("bad request: {e}")))?;
                let to = op.to_place.as_deref().unwrap_or(&op.place);
                match op.kind {
                    OpKind::Copy => {
                        self.needs(name, &op.place, Access::Read)?;
                        self.needs(name, to, Access::Write)
                    }
                    OpKind::Move => {
                        self.needs(name, &op.place, Access::Write)?;
                        self.needs(name, to, Access::Write)
                    }
                    OpKind::Delete => self.needs(name, &op.place, Access::Write),
                    _ => Err(Reply::error(403, "your login may not do this")),
                }
            }
            ("/api/files/cancel" | "/api/files/undo", true) => {
                let id = body["id"].as_u64();
                let jobs = self
                    .backend
                    .file_jobs()
                    .map_err(|why| Reply::error(502, &why))?;
                let job = jobs
                    .iter()
                    .find(|j| Some(j.id) == id && j.by.as_deref() == Some(name))
                    .ok_or_else(|| Reply::error(404, "you have no such job"))?;
                if path.ends_with("/cancel") {
                    return Ok(());
                }
                // It writes where the job was: they must still be allowed to.
                let own = self.own_share(name);
                for step in &job.undo {
                    match step {
                        UndoStep::Back { from, to } => {
                            if !step.from_trash() {
                                self.needs(
                                    name,
                                    &place_of(name, own.as_deref(), from),
                                    Access::Write,
                                )?;
                            }
                            self.needs(name, &place_of(name, own.as_deref(), to), Access::Write)?;
                        }
                        UndoStep::Remove { at } => {
                            self.needs(name, &place_of(name, own.as_deref(), at), Access::Write)?;
                        }
                    }
                }
                Ok(())
            }
            _ => Err(Reply::error(403, "your login may not do this")),
        }
    }

    /// Of the places files are browsed in, those `seen` may open.
    pub(crate) fn roots_for(&self, seen: Option<&Seen>, roots: Vec<FileRoot>) -> Vec<FileRoot> {
        let Some(name) = user_of(seen) else {
            return roots;
        };
        // Their own folder first, as large as the share it is in.
        let own = self.own_share(name).and_then(|share| {
            let whole = roots.iter().find(|r| r.place == format!("share/{share}"))?;
            Some(FileRoot {
                place: format!("own/{share}/{name}"),
                label: name.into(),
                path: whole.path.join(name),
                ..whole.clone()
            })
        });
        let shares = roots.into_iter().filter_map(|mut r| {
            match self.access(name, &r.place) {
                Access::None => return None,
                Access::Read => r.read_only = true,
                Access::Write => {}
            }
            Some(r)
        });
        own.into_iter().chain(shares).collect()
    }

    /// Of the file jobs, those `seen` may know of.
    pub(crate) fn jobs_for(&self, seen: Option<&Seen>, mut jobs: Vec<FileJob>) -> Vec<FileJob> {
        if let Some(name) = user_of(seen) {
            jobs.retain(|j| j.by.as_deref() == Some(name));
        }
        jobs
    }

    /// Gives a Paritas user a login of their own, changes it, or takes it
    /// away: `{"name":"anna","role":"viewer","password":"…"}`, the role `off`
    /// for none.
    pub(crate) fn set_web_user(&self, req: &HttpRequest, body: &Value) -> Reply {
        let (Some(name), Some(role)) = (body["name"].as_str(), body["role"].as_str()) else {
            return Reply::error(400, "give name and role");
        };
        if role == "off" {
            log(req, &format!("take the web login of {name} away"));
            let done = self.auth.forget_user(name).map(|had| {
                if had {
                    format!("{name} can no longer log in here")
                } else {
                    format!("{name} had no login here")
                }
            });
            self.reap_consoles();
            return Reply::done(done);
        }
        let role = match Role::parse(role) {
            Ok(r) => r,
            Err(why) => return Reply::error(400, &why),
        };
        match self.backend.users() {
            Ok(users) if users.iter().any(|u| u == name) => {}
            Ok(_) => return Reply::error(404, &format!("there is no user {name}")),
            Err(why) => return Reply::error(502, &why),
        }
        let password = body["password"].as_str().filter(|p| !p.is_empty());
        log(
            req,
            &format!(
                "let {name} log in as {}{}",
                role.name(),
                if password.is_some() {
                    ", with a new password"
                } else {
                    ""
                }
            ),
        );
        let done = self.auth.set_user(name, role, password);
        self.reap_consoles();
        Reply::done(done.map(|()| format!("{name} can log in here as {}", role.name())))
    }

    /// What the page is told of whoever is logged in.
    pub(crate) fn session_of(&self, seen: &Seen, session: &str) -> Value {
        json!({
            "name": seen.who,
            "role": seen.role,
            "may": allowed(seen.role, false).map(|see| json!({
                "see": see,
                "change": allowed(seen.role, true),
            })),
            // One that cannot be read is on: it keeps others out.
            "two_step": self.auth.two_step_of(session).unwrap_or(true),
        })
    }

    /// Whether `req` has the CSRF token of the session `seen`.
    pub(crate) fn csrf_right(req: &HttpRequest, seen: &Seen) -> bool {
        req.csrf.is_some_and(|t| auth::same(t, &seen.csrf))
    }
}

/// The place `loc`, a step of a job done for `name`, is in as they know it:
/// what was deleted is noted by its disk, where a share is a folder. `own`:
/// the share their own folder is in.
fn place_of(name: &str, own: Option<&str>, loc: &Loc) -> String {
    if !loc.place.starts_with("disk/") {
        return loc.place.clone();
    }
    let mut parts = loc.path.split('/').filter(|p| !p.is_empty());
    match (parts.next(), parts.next()) {
        (Some(share), Some(folder)) if own == Some(share) && folder == name => {
            format!("own/{share}/{name}")
        }
        (Some(share), _) => format!("share/{share}"),
        _ => loc.place.clone(),
    }
}

/// The name of someone who has files only.
pub(crate) fn user_of(seen: Option<&Seen>) -> Option<&str> {
    seen.filter(|s| s.role == Role::User)?.who.as_deref()
}
