//! The NAS's users: who may use the shares over SMB.
//!
//! Each is a system account without a home or a login shell, in the
//! `users` group, marked as a Paritas user in its comment (GECOS) field,
//! with a Samba password (in Samba's own password database). Only accounts
//! so marked are listed or removed.
//!
//! Each gets a number (uid) of its own, from [`FIRST`] on. Files keep the
//! number of who wrote them, so a number is never given twice, not even
//! after its user is removed: the highest one given is kept with the
//! settings ([`NUMBERS`]).

/// The comment (GECOS) field that marks a Paritas user.
pub const MARK: &str = "Paritas user";

/// Where the Paritas OS keeps the users on its USB stick (restored at
/// boot): their `/etc/passwd` and `/etc/shadow` lines. Only written if
/// `/boot/config` exists.
pub const SAVED: &str = "/boot/config/users";

/// The first number for a user: above those that other accounts, and
/// containers (often 1000), have.
pub const FIRST: u32 = 3000;

/// The last one: those above are the system's own.
const LAST: u32 = 59_999;

/// The file with the highest number ever given, beside the users saved.
pub const NUMBERS: &str = "numbers";

/// The highest number given as far as is known: from the text of a
/// [`NUMBERS`] file, and the Paritas users of a passwd-format listing.
pub fn highest(numbers: &str, passwd: &str) -> u32 {
    let kept = numbers.trim().parse().unwrap_or(0);
    let used = passwd.lines().filter_map(|l| {
        let fields: Vec<&str> = l.split(':').collect();
        (fields.len() >= 5 && fields[4] == MARK).then(|| fields[2].parse().ok())?
    });
    used.fold(kept, u32::max)
}

/// The number for a new user: above `highest`, and no other account's.
pub fn next_number(highest: u32, passwd: &str) -> Result<u32, String> {
    let taken: std::collections::BTreeSet<u32> = passwd
        .lines()
        .filter_map(|l| l.split(':').nth(2)?.parse().ok())
        .collect();
    (highest.saturating_add(1).max(FIRST)..=LAST)
        .find(|n| !taken.contains(n))
        .ok_or_else(|| format!("no user number is left below {LAST}"))
}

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

    /// Where the highest number given is kept: with the settings on the
    /// Paritas OS, with the records elsewhere.
    fn numbers_file() -> std::path::PathBuf {
        let saved = std::path::Path::new(SAVED);
        if saved.parent().is_some_and(|p| p.is_dir()) {
            saved.join(NUMBERS)
        } else {
            "/var/lib/paritas/user-numbers".into()
        }
    }

    /// The highest number given, as far as is known.
    fn highest_given(passwd: &str) -> Result<u32, String> {
        let file = numbers_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => Ok(highest(&text, passwd)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(highest("", passwd)),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    /// Keeps `number` as the highest given. Done before it is used, so that
    /// a power cut cannot have it given again.
    fn keep_highest(number: u32) -> Result<(), String> {
        let file = numbers_file();
        let err = |e| format!("{}: {e}", file.display());
        let tmp = file.with_extension("new");
        std::fs::create_dir_all(file.parent().expect("a file in a folder")).map_err(err)?;
        let mut f = std::fs::File::create(&tmp).map_err(err)?;
        writeln!(f, "{number}")
            .and_then(|()| f.sync_all())
            .and_then(|()| std::fs::rename(&tmp, &file))
            .map_err(err)
    }

    fn passwd() -> Result<String, String> {
        std::fs::read_to_string("/etc/passwd").map_err(|e| format!("/etc/passwd: {e}"))
    }

    /// The Paritas users.
    pub fn list() -> Result<Vec<String>, String> {
        passwd().map(|p| users_in(&p))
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
        let now = passwd()?;
        let number = next_number(highest_given(&now)?, &now)?;
        keep_highest(number)?;
        run(
            "useradd",
            &[
                "-u",
                &number.to_string(),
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
        // One made before numbers were kept has the highest yet, maybe.
        keep_highest(highest_given(&passwd()?)?)?;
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

    #[test]
    fn a_number_is_never_given_twice() {
        let line = |name: &str, n: u32, mark: &str| format!("{name}:x:{n}:100:{mark}:/:/bin/no\n");
        let bob = line("bob", 65_000, "Bob");
        assert_eq!(highest("", &bob), 0, "not a Paritas user");
        assert_eq!(next_number(0, &bob), Ok(FIRST));
        // One from before, with a number from before.
        let old = line("alice", 1001, MARK) + &bob;
        assert_eq!(next_number(highest("", &old), &old), Ok(FIRST));
        // The last user was removed: their number stays theirs.
        assert_eq!(next_number(highest("3000\n", &old), &old), Ok(3001));
        let taken = old.clone() + &line("app", 3001, "Some app");
        assert_eq!(next_number(3000, &taken), Ok(3002));
        // A list ahead of the file, and a file that makes no sense.
        let ahead = old + &line("zoe", 3007, MARK);
        assert_eq!(highest("3002", &ahead), 3007);
        assert_eq!(highest("what", &ahead), 3007);
        assert!(next_number(LAST, "").is_err());
        assert!(next_number(u32::MAX, "").is_err());
    }
}
