//! The NAS's users: who may use the shares over SMB.
//!
//! Each is a system account without a home or a login shell, in the
//! `users` group, marked as a Paritas user in its comment (GECOS) field,
//! with a Samba password (in Samba's own password database). Only accounts
//! so marked are listed or removed.

/// The comment (GECOS) field that marks a Paritas user.
pub const MARK: &str = "Paritas user";

/// Where the Paritas OS keeps the users on its USB stick (restored at
/// boot): their `/etc/passwd` and `/etc/shadow` lines. Only written if
/// `/boot/config` exists.
pub const SAVED: &str = "/boot/config/users";

/// The lines of a passwd- or shadow-format listing for `users`.
pub fn lines_of(listing: &str, users: &[String]) -> String {
    listing
        .lines()
        .filter(|l| {
            users
                .iter()
                .any(|u| l.split(':').next() == Some(u.as_str()))
        })
        .map(|l| format!("{l}\n"))
        .collect()
}

/// The Paritas users in a passwd-format listing, by name.
pub fn users_in(passwd: &str) -> Vec<String> {
    let mut users: Vec<String> = passwd
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            (fields.len() >= 5 && fields[4] == MARK).then(|| fields[0].to_owned())
        })
        .collect();
    users.sort();
    users
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use crate::exports::{check_user_name, installed};
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn run(program: &str, args: &[&str], input: Option<&str>) -> Result<(), String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run {program}: {e}"))?;
        if let Some(text) = input {
            let mut stdin = child.stdin.take().expect("piped");
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("{program}: {e}"))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("{program}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{program}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    /// Saves the Paritas users to the USB stick, on the Paritas OS.
    fn save() -> Result<(), String> {
        let dir = std::path::Path::new(SAVED);
        if !dir.parent().is_some_and(|p| p.is_dir()) {
            return Ok(());
        }
        let users = list()?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for file in ["passwd", "shadow"] {
            let listing = std::fs::read_to_string(format!("/etc/{file}"))
                .map_err(|e| format!("/etc/{file}: {e}"))?;
            let path = dir.join(file);
            let tmp = dir.join(format!("{file}.new"));
            std::fs::write(&tmp, lines_of(&listing, &users))
                .and_then(|()| std::fs::rename(&tmp, &path))
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(())
    }

    /// The Paritas users.
    pub fn list() -> Result<Vec<String>, String> {
        std::fs::read_to_string("/etc/passwd")
            .map(|p| users_in(&p))
            .map_err(|e| format!("/etc/passwd: {e}"))
    }

    fn check_password(password: &str) -> Result<(), String> {
        if password.is_empty() || password.contains(['\n', '\r', '\0']) {
            return Err("a password must not be empty or span lines".into());
        }
        Ok(())
    }

    /// Sets user `name`'s Samba password.
    pub fn set_password(name: &str, password: &str) -> Result<(), String> {
        check_password(password)?;
        if !list()?.iter().any(|u| u == name) {
            return Err(format!("there is no Paritas user {name}"));
        }
        if !installed("smbpasswd") {
            return Err("Samba is not installed (apt install samba)".into());
        }
        run(
            "smbpasswd",
            &["-a", "-s", name],
            Some(&format!("{password}\n{password}\n")),
        )
    }

    /// Adds user `name` with `password`.
    pub fn add(name: &str, password: &str) -> Result<(), String> {
        check_user_name(name)?;
        check_password(password)?;
        if crate::exports::lookup_id("/etc/passwd", name).is_some() {
            return Err(format!("{name} already has an account on this system"));
        }
        if !installed("smbpasswd") {
            return Err("Samba is not installed (apt install samba)".into());
        }
        run(
            "useradd",
            &[
                "-M",
                "-N",
                "-g",
                "users",
                "-s",
                "/usr/sbin/nologin",
                "-c",
                MARK,
                name,
            ],
            None,
        )?;
        if let Err(e) = set_password(name, password) {
            let _ = run("userdel", &[name], None);
            return Err(e);
        }
        save()
    }

    /// Removes Paritas user `name` (their files stay).
    pub fn remove(name: &str) -> Result<(), String> {
        if !list()?.iter().any(|u| u == name) {
            return Err(format!("there is no Paritas user {name}"));
        }
        if installed("smbpasswd") {
            let _ = run("smbpasswd", &["-x", name], None);
        }
        run("userdel", &[name], None)?;
        save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\n\
                      zoe:x:1002:100:Paritas user:/home/zoe:/usr/sbin/nologin\n\
                      alice:x:1001:100:Paritas user:/home/alice:/usr/sbin/nologin\n\
                      bob:x:1000:1000:Bob,,,:/home/bob:/bin/bash\n";
        assert_eq!(users_in(passwd), ["alice", "zoe"]);
        assert_eq!(
            lines_of(passwd, &["zoe".into()]),
            "zoe:x:1002:100:Paritas user:/home/zoe:/usr/sbin/nologin\n"
        );
    }
}
