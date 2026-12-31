//! File work with one person's own rights.
//!
//! The server runs as root, and works on files so. Someone who has files
//! only on the web page ([`crate::web_users::Role::User`]) must get no more
//! that way than over SMB, where Samba takes on their account: not what the
//! files' own permissions keep from them, such as another user's folder. So
//! what is asked for them is done by a thread that has their user number
//! and the `users` group for files, as Samba has it, and whose files are
//! then theirs.
//!
//! Only the thread's rights to files change (`setfsuid`): it stays root in
//! all else, and is again for files too where the server's own are at work
//! ([`rooted`]): its records, the trash, and opening a share.

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(not(target_os = "linux"))]
mod other {
    /// Nobody: nothing is done for one person here.
    pub fn name() -> Option<String> {
        None
    }

    /// Nothing to hold.
    pub fn rooted() {}
}
#[cfg(not(target_os = "linux"))]
pub use other::*;

#[cfg(target_os = "linux")]
mod sys {
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;

    /// Whose rights are taken on.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Person {
        name: String,
        uid: u32,
        gid: u32,
    }

    thread_local! {
        /// For whom this thread works, if for one person.
        static WHO: RefCell<Option<Arc<Person>>> = const { RefCell::new(None) };
        /// How many [`Rooted`] are held.
        static ROOTED: Cell<u32> = const { Cell::new(0) };
    }

    /// For whom this thread works, if for one person: their name.
    pub fn name() -> Option<String> {
        WHO.with_borrow(|w| w.as_ref().map(|p| p.name.clone()))
    }

    /// The same, but nobody while [`rooted`].
    pub(crate) fn limited() -> Option<Arc<Person>> {
        if ROOTED.get() > 0 {
            return None;
        }
        WHO.with_borrow(Clone::clone)
    }

    impl Person {
        /// Their name.
        pub fn name(&self) -> &str {
            &self.name
        }

        /// Whether they may add to, and take from, a folder with this
        /// `stat`, by its permissions.
        pub fn may_change(&self, st: &libc::stat) -> bool {
            let class = if st.st_uid == self.uid {
                6
            } else if st.st_gid == self.gid {
                3
            } else {
                0
            };
            st.st_mode >> class & 0o3 == 0o3
        }

        /// Whether something in the folder `dir` is theirs to take away: not
        /// what is another's in a folder where each keeps their own (the
        /// sticky bit).
        pub fn may_take(&self, dir: &libc::stat, entry: &libc::stat) -> bool {
            self.may_change(dir)
                && (dir.st_mode & libc::S_ISVTX == 0
                    || dir.st_uid == self.uid
                    || entry.st_uid == self.uid)
        }
    }

    /// Gives this thread's file work the user and group numbers.
    fn set_ids(uid: u32, gid: u32) -> Result<(), String> {
        // SAFETY: calls without pointers. Each returns what was before, so a
        // second one, of a number there cannot be, tells what is now.
        let is = unsafe {
            libc::setfsgid(gid);
            libc::setfsuid(uid);
            (
                libc::setfsuid(u32::MAX) as u32,
                libc::setfsgid(u32::MAX) as u32,
            )
        };
        if is == (uid, gid) {
            Ok(())
        } else {
            Err("cannot take on the user's rights".into())
        }
    }

    /// Gives this thread, and no other, the groups.
    fn set_groups(groups: &[u32]) -> Result<(), String> {
        // SAFETY: as many numbers as said. The system call itself, as libc's
        // own function changes every thread.
        let r = unsafe { libc::syscall(libc::SYS_setgroups, groups.len(), groups.as_ptr()) };
        if r == 0 {
            Ok(())
        } else {
            Err(format!(
                "cannot take on the user's groups: {}",
                std::io::Error::last_os_error()
            ))
        }
    }

    fn groups() -> Result<Vec<u32>, String> {
        let fail = || format!("groups: {}", std::io::Error::last_os_error());
        // SAFETY: asks for the count only.
        let n = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        let mut list = vec![0u32; usize::try_from(n).map_err(|_| fail())?];
        // SAFETY: room for as many as said.
        let n = unsafe { libc::getgroups(n, list.as_mut_ptr()) };
        list.truncate(usize::try_from(n).map_err(|_| fail())?);
        Ok(list)
    }

    /// While held, this thread works on files with one person's rights.
    #[must_use]
    #[derive(Debug)]
    pub struct Acting {
        groups: Vec<u32>,
        /// Rights belong to the thread that took them.
        _here: std::marker::PhantomData<*const ()>,
    }

    impl Drop for Acting {
        fn drop(&mut self) {
            WHO.set(None);
            // The rights left out are root's own: getting them back cannot
            // fail, and if it did, the thread must not go on as if it had.
            let back = set_ids(0, 0).and_then(|()| set_groups(&self.groups));
            if let Err(why) = back {
                eprintln!("paritasd: {why}: stopping");
                std::process::abort();
            }
        }
    }

    /// Works for the Paritas user `name` from here on, until what is
    /// returned is dropped.
    pub fn begin(name: &str) -> Result<Acting, String> {
        if !crate::users::list()?.iter().any(|u| u == name) {
            return Err(format!("there is no user {name}"));
        }
        let uid = crate::exports::lookup_id("/etc/passwd", name)
            .filter(|uid| *uid != 0)
            .ok_or_else(|| format!("there is no user {name}"))?;
        // As Samba has it ("force group = users").
        let gid = crate::exports::lookup_id("/etc/group", "users").unwrap_or(100);
        adopt(Arc::new(Person {
            name: name.into(),
            uid,
            gid,
        }))
    }

    fn adopt(who: Arc<Person>) -> Result<Acting, String> {
        // SAFETY: a call without arguments.
        if unsafe { libc::geteuid() } != 0 {
            return Err("only root can work on files for one person".into());
        }
        if WHO.with_borrow(Option::is_some) {
            return Err("this thread works for somebody already".into());
        }
        // From here on, whatever fails puts back what there was.
        let acting = Acting {
            groups: groups()?,
            _here: std::marker::PhantomData,
        };
        set_groups(&[who.gid])?;
        set_ids(who.uid, who.gid)?;
        WHO.set(Some(who));
        Ok(acting)
    }

    /// While held, this thread has root's rights to files again.
    #[must_use]
    #[derive(Debug)]
    pub struct Rooted(std::marker::PhantomData<*const ()>);

    /// For the server's own files, not for what a person named: root's
    /// rights again, until what is returned is dropped. Nothing changes if
    /// the thread works for nobody.
    pub fn rooted() -> Rooted {
        if ROOTED.get() == 0
            && WHO.with_borrow(Option::is_some)
            && let Err(why) = set_ids(0, 0)
        {
            // It goes on with less, and says so where it fails.
            eprintln!("paritasd: {why}");
        }
        ROOTED.set(ROOTED.get() + 1);
        Rooted(std::marker::PhantomData)
    }

    impl Drop for Rooted {
        fn drop(&mut self) {
            ROOTED.set(ROOTED.get() - 1);
            if ROOTED.get() == 0
                && let Some(who) = WHO.with_borrow(Clone::clone)
                && let Err(why) = set_ids(who.uid, who.gid)
            {
                // Never on with more than they have.
                eprintln!("paritasd: {why}: stopping");
                std::process::abort();
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        fn st(uid: u32, gid: u32, mode: u32) -> libc::stat {
            // SAFETY: zeroed stat is valid.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            (st.st_uid, st.st_gid, st.st_mode) = (uid, gid, mode);
            st
        }

        fn anna() -> Person {
            Person {
                name: "anna".into(),
                uid: 3000,
                gid: 100,
            }
        }

        #[test]
        fn what_permissions_let_them() {
            let a = anna();
            assert!(a.may_change(&st(0, 100, 0o2775)));
            assert!(!a.may_change(&st(0, 100, 0o2755)));
            assert!(!a.may_change(&st(3001, 100, 0o700)));
            assert!(a.may_change(&st(3000, 100, 0o700)));
            // Whose folder it is counts first, then the group.
            assert!(!a.may_change(&st(3000, 100, 0o077)));
            assert!(!a.may_change(&st(0, 100, 0o707)));
            assert!(a.may_change(&st(0, 0, 0o777)));
            // Where each keeps their own.
            let sticky = st(0, 0, 0o1777);
            assert!(!a.may_take(&sticky, &st(3001, 100, 0o666)));
            assert!(a.may_take(&sticky, &st(3000, 100, 0o600)));
        }

        /// Only as root: elsewhere it is refused.
        #[test]
        fn a_thread_has_their_rights_and_gives_them_back() {
            // SAFETY: a call without arguments.
            if unsafe { libc::geteuid() } != 0 {
                assert!(adopt(Arc::new(anna())).is_err());
                assert_eq!(name(), None);
                return;
            }
            let dir = std::env::temp_dir().join(format!("paritas-acting-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
            let secret = dir.join("secret");
            std::fs::write(&secret, "root's").unwrap();
            std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
            // Root's group does not go with them either.
            let grouped = dir.join("grouped");
            std::fs::write(&grouped, "root's").unwrap();
            std::fs::set_permissions(&grouped, std::fs::Permissions::from_mode(0o640)).unwrap();
            let before = groups().unwrap();
            {
                let _acting = adopt(Arc::new(anna())).unwrap();
                assert_eq!(name().as_deref(), Some("anna"));
                assert!(adopt(Arc::new(anna())).is_err());
                assert_eq!(name().as_deref(), Some("anna"));
                assert!(std::fs::read(&secret).is_err());
                assert!(std::fs::read(&grouped).is_err());
                std::fs::write(dir.join("hers"), "x").unwrap();
                let hers = std::fs::metadata(dir.join("hers")).unwrap();
                assert_eq!((hers.uid(), hers.gid()), (3000, 100));
                {
                    let _outer = rooted();
                    assert!(limited().is_none());
                    {
                        let _inner = rooted();
                    }
                    assert!(std::fs::read(&secret).is_ok());
                }
                assert!(limited().is_some());
                assert!(std::fs::read(&secret).is_err());
            }
            assert_eq!(name(), None);
            assert_eq!(groups().unwrap(), before);
            assert!(std::fs::read(&secret).is_ok());
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
