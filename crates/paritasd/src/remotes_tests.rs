use super::*;
use std::sync::Arc;

/// A system where another computer, `nas`, has one share, `films`, for the
/// user `anna` with the password `it's, me`.
#[derive(Clone)]
struct Fake {
    root: PathBuf,
    ran: Arc<Mutex<Vec<String>>>,
    mounts: Arc<Mutex<Vec<PathBuf>>>,
    credentials: Arc<Mutex<String>>,
    away: Arc<Mutex<bool>>,
    busy: Arc<Mutex<bool>>,
    ends: Arc<Mutex<bool>>,
    /// Guests are let in without a name only.
    nameless: Arc<Mutex<bool>>,
    /// How long it is waited for the other computer while it is away.
    patience: Arc<Mutex<Duration>>,
}

impl Programs for Fake {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
        let line = format!("{program} {}", args.join(" "));
        self.ran.lock().unwrap().push(line.clone());
        let away = *self.away.lock().unwrap();
        if line == "systemctl show -P SystemState" {
            let ends = *self.ends.lock().unwrap();
            return Ok(if ends { "stopping\n" } else { "running\n" }.into());
        }
        if program == "systemd-escape" {
            let name = args[2].trim_matches('/').replace('/', "-");
            return Ok(format!("{name}.mount\n"));
        }
        if line.contains(" mount ") {
            if away {
                return Err("mount error(113): could not connect to 10.0.0.9".into());
            }
            let options = args[args.len() - 3];
            if let Some(file) = options
                .split(',')
                .find_map(|o| o.strip_prefix("credentials="))
            {
                let text = std::fs::read_to_string(self.host(Path::new(file))).unwrap();
                *self.credentials.lock().unwrap() = text.clone();
                if !text.contains("password=it's, me\n") {
                    return Err(said("mount error(13): Permission denied"));
                }
            }
            if *self.nameless.lock().unwrap() && options.contains("username=guest") {
                return Err(said("mount error(13): Permission denied"));
            }
            if !args[args.len() - 2].starts_with("//nas/films") {
                return Err(said("mount error(2): No such file or directory"));
            }
            let point = PathBuf::from(args[args.len() - 1]);
            self.mounts.lock().unwrap().push(point);
        }
        if line.contains("umount ") {
            if *self.busy.lock().unwrap() && !args.contains(&"-l") {
                return Err("umount: /mnt/remotes/x: target is busy.".into());
            }
            if away && !args.contains(&"-l") {
                return Err("timeout failed (exit status: 124)".into());
            }
            let point = Path::new(args[args.len() - 1]);
            self.mounts.lock().unwrap().retain(|m| m != point);
        }
        if line.contains(" stat ") {
            if away {
                let patience = *self.patience.lock().unwrap();
                std::thread::sleep(patience);
                return Err(String::new());
            }
            return Ok("4096 1000 250\n".into());
        }
        Ok(String::new())
    }

    fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        crate::record::save(&self.host(path), text.as_bytes()).map_err(|e| e.to_string())
    }

    fn host(&self, path: &Path) -> PathBuf {
        self.root.join(path.strip_prefix("/").unwrap())
    }

    fn mounted(&self, point: &Path) -> bool {
        self.mounts.lock().unwrap().iter().any(|m| m == point)
    }

    fn free(&self, _: &Path) -> Option<u64> {
        None
    }
}

fn system(name: &str) -> (Fake, Remotes) {
    let root = std::env::temp_dir().join(format!("paritas-remotes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("usr/sbin")).unwrap();
    std::fs::write(root.join("usr/sbin/mount.cifs"), "").unwrap();
    let fake = Fake {
        root: root.clone(),
        ran: Arc::default(),
        mounts: Arc::default(),
        credentials: Arc::default(),
        away: Arc::default(),
        busy: Arc::default(),
        ends: Arc::default(),
        nameless: Arc::default(),
        patience: Arc::default(),
    };
    let config = root.join("remotes.json");
    let remotes = Remotes::with_programs(Some(config), Path::new("/mnt"), Box::new(fake.clone()));
    (fake, remotes)
}

fn films() -> RemoteShare {
    RemoteShare {
        name: "Films".into(),
        host: "nas".into(),
        share: "films".into(),
        user: "anna".into(),
        password: "it's, me".into(),
        automatic: true,
        ..RemoteShare::default()
    }
}

#[test]
fn mounted_to_read_only_and_to_write() {
    let (fake, remotes) = system("modes");
    let mut share = films();
    share.read_only = true;
    let said = remotes.save(share.clone(), None).unwrap();
    assert!(said.ends_with("/mnt/remotes/Films, to read only"), "{said}");
    let line = |fake: &Fake| {
        let ran = fake.ran.lock().unwrap();
        ran.iter().rfind(|l| l.contains(" mount ")).unwrap().clone()
    };
    let how = line(&fake);
    assert!(how.contains(" -o ro,") && how.contains(",soft,"), "{how}");
    assert!(how.ends_with(" //nas/films /mnt/remotes/Films"), "{how}");
    // The password is in no command, and its file is gone.
    assert!(!fake.ran.lock().unwrap().iter().any(|l| l.contains("it's")));
    assert_eq!(
        std::fs::read_dir(fake.root.join("run/paritas"))
            .unwrap()
            .count(),
        0
    );
    let info = remotes.info();
    let shown = &info.shares[0];
    assert_eq!(
        (shown.state, shown.settings.password.as_str()),
        (State::Connected, KEPT)
    );
    assert_eq!((shown.bytes, shown.free), (4_096_000, 1_024_000));
    // Changed, with the password as it was shown: it is mounted anew.
    share.password = KEPT.into();
    share.read_only = false;
    share.encrypt = true;
    remotes.save(share.clone(), Some("Films")).unwrap();
    let how = line(&fake);
    assert!(how.contains(" -o rw,") && how.contains(",seal "), "{how}");
    assert_eq!(fake.mounts.lock().unwrap().len(), 1);
    // To another computer it is not sent.
    share.host = "elsewhere".into();
    let why = remotes.save(share, Some("Films")).unwrap_err();
    assert!(why.contains("give the password again"), "{why}");
    let _ = std::fs::remove_dir_all(&fake.root);
}

#[test]
fn what_goes_wrong_is_said_in_words() {
    let (fake, remotes) = system("wrong");
    let mut share = films();
    share.password = "wrong".into();
    let why = remotes.save(share.clone(), None).unwrap_err();
    assert!(
        why.contains("nas refused the user or the password"),
        "{why}"
    );
    assert!(why.ends_with("(it is tried again in an hour)"), "{why}");
    // Not in five minutes: that would lock the user out there.
    let next = remotes.with("Films", |s| s.next).unwrap();
    assert!(next - Instant::now() > Duration::from_secs(3000));
    assert_eq!(remotes.info().shares[0].state, State::Failed);
    assert!(remotes.save(films(), None).unwrap_err().contains("already"));
    share = films();
    share.share = "music".into();
    let why = remotes.save(share, Some("Films")).unwrap_err();
    assert!(why.contains("nas has no share called music"), "{why}");
    let guest = RemoteShare {
        user: String::new(),
        ..films()
    };
    assert!(why_of(&guest, 13).contains("does not let guests"));
    assert!(why_of(&films(), 112).contains("does not answer"));
    assert!(why_of(&films(), 95).contains("no version of SMB"));
    let sealed = RemoteShare {
        encrypt: true,
        ..films()
    };
    assert!(why_of(&sealed, 95).contains("does not encrypt"));
    assert!(why_of(&films(), 104).contains("or only SMB 1"));
    for nothing in ["", "timeout failed (exit status: 124)"] {
        assert!(super::why(&films(), nothing).contains("did not answer in time"));
    }
    let _ = std::fs::remove_dir_all(&fake.root);
}

/// What is handed on of what `mount.cifs` says.
fn said(error: &str) -> String {
    let all = format!(
        "{error}\nRefer to the mount.cifs(8) manual page (e.g. man mount.cifs) and kernel log \
         messages (dmesg)\n"
    );
    crate::fs::last_words(&all).to_owned()
}

fn why_of(share: &RemoteShare, code: u32) -> String {
    super::why(share, &said(&format!("mount error({code}): x")))
}

#[test]
fn taken_off_and_forgotten() {
    let (fake, remotes) = system("off");
    remotes.save(films(), None).unwrap();
    let mut quiet = |_: Level, _: &str, _: &str| panic!("nothing to tell");
    *fake.busy.lock().unwrap() = true;
    let act = |action| remotes.act("Films", &action);
    let why = act(RemoteAction::Disconnect { force: false }).unwrap_err();
    assert!(why.contains("is in use"), "{why}");
    act(RemoteAction::Disconnect { force: true }).unwrap();
    assert_eq!(remotes.info().shares[0].state, State::Off);
    // What the user took off stays off, until they say otherwise.
    remotes.keep_up(&mut quiet);
    assert_eq!(remotes.info().shares[0].state, State::Off);
    act(RemoteAction::Connect).unwrap();
    assert_eq!(remotes.info().shares[0].state, State::Connected);
    *fake.busy.lock().unwrap() = false;
    *fake.away.lock().unwrap() = true;
    let why = act(RemoteAction::Disconnect { force: false }).unwrap_err();
    assert!(why.contains("does not answer. By force"), "{why}");
    *fake.away.lock().unwrap() = false;
    act(RemoteAction::Forget { force: false }).unwrap();
    assert!(remotes.info().shares.is_empty() && fake.mounts.lock().unwrap().is_empty());
    assert!(!fake.root.join("mnt/remotes/Films").exists());
    assert!(
        act(RemoteAction::Connect)
            .unwrap_err()
            .contains("no remote share")
    );
    let _ = std::fs::remove_dir_all(&fake.root);
}

/// All the shares of a computer that is gone are found silent in the time it
/// takes for one.
#[test]
fn those_of_one_computer_are_looked_at_together() {
    let (fake, remotes) = system("together");
    for n in 0..8 {
        let name = format!("Films {n}");
        remotes.save(RemoteShare { name, ..films() }, None).unwrap();
    }
    *fake.away.lock().unwrap() = true;
    *fake.patience.lock().unwrap() = Duration::from_millis(500);
    for n in 0..8 {
        remotes.with(&format!("Films {n}"), |s| s.looked = None);
    }
    let start = Instant::now();
    remotes.keep_up(&mut |_, _, _| {});
    assert!(start.elapsed() < Duration::from_secs(2), "one by one");
    let info = remotes.info();
    assert!(info.shares.iter().all(|s| s.state == State::Silent));
    let _ = std::fs::remove_dir_all(&fake.root);
}

#[test]
fn one_that_is_away_is_told_once_and_again_when_back() {
    let (fake, remotes) = system("away");
    *fake.away.lock().unwrap() = true;
    remotes.save(films(), None).unwrap_err();
    let mut told: Vec<String> = Vec::new();
    remotes.keep_up(&mut |_, subject, _| told.push(subject.into()));
    assert!(told.is_empty(), "not at once: {told:?}");
    // Ten minutes later.
    let past = |remotes: &Remotes| {
        remotes.with("Films", |s| {
            s.away = Instant::now().checked_sub(TOLD_AFTER);
            s.next = None;
            s.looked = None;
        });
    };
    past(&remotes);
    remotes.keep_up(&mut |_, subject, _| told.push(subject.into()));
    past(&remotes);
    remotes.keep_up(&mut |_, subject, _| told.push(subject.into()));
    assert_eq!(told, ["Remote share Films is away"]);
    *fake.away.lock().unwrap() = false;
    past(&remotes);
    remotes.keep_up(&mut |_, subject, _| told.push(subject.into()));
    assert_eq!(told[1..], ["Remote share Films is back"]);
    // Mounted, and the other computer goes away: it is not taken off.
    *fake.away.lock().unwrap() = true;
    remotes.with("Films", |s| s.looked = None);
    remotes.keep_up(&mut |_, subject, _| told.push(subject.into()));
    let info = remotes.info();
    assert_eq!(info.shares[0].state, State::Silent);
    assert!(
        info.shares[0]
            .error
            .as_ref()
            .unwrap()
            .contains("does not answer")
    );
    let _ = std::fs::remove_dir_all(&fake.root);
}

#[test]
fn what_may_be_given() {
    let ok = |change: &dyn Fn(&mut RemoteShare)| {
        let mut s = films();
        change(&mut s);
        s.check().map(|()| s)
    };
    let s = ok(&|s| {
        s.host = "\\\\NAS\\My Films\\new\\2026".into();
        s.share.clear();
        s.user = "HOME\\anna".into();
    })
    .unwrap();
    assert_eq!(s.source(), "//NAS/My Films/new/2026");
    assert_eq!(s.address(), s.source());
    assert_eq!((s.domain.as_str(), s.user.as_str()), ("HOME", "anna"));
    assert!(ok(&|s| s.host = "smb://nas/".into()).is_ok_and(|s| s.host == "nas"));
    // A port of its own; an IPv6 address has colons, too.
    let s = ok(&|s| s.host = "//nas:1445/films".into()).unwrap();
    assert_eq!(
        (s.host.as_str(), s.port, s.source().as_str()),
        ("nas", Some(1445), "//nas/films")
    );
    assert_eq!(s.address(), "//nas:1445/films");
    assert!(s.options(GUEST).ends_with(",port=1445"));
    assert!(ok(&|s| s.host = "nas:445".into()).is_ok_and(|s| s.port.is_none()));
    assert!(
        ok(&|s| s.host = "fd00::9".into()).is_ok_and(|s| s.host == "fd00::9" && s.port.is_none())
    );
    assert!(
        ok(&|s| s.host = "[fd00::9]:1445".into())
            .is_ok_and(|s| s.host == "fd00::9" && s.port == Some(1445))
    );
    assert!(
        ok(&|s| s.host = "nas:smb".into()).is_err() && ok(&|s| s.host = "nas:0".into()).is_err()
    );
    // Nothing that would be an option of the mount, or lead elsewhere.
    for bad in ["films,uid=0", "a\nb", "a/b", "-x"] {
        assert!(ok(&|s| s.share = bad.into()).is_err(), "{bad}");
    }
    assert!(ok(&|s| s.folder = "a/../../b".into()).is_err());
    assert!(ok(&|s| s.folder = "a,exec".into()).is_err());
    assert!(ok(&|s| s.user = "anna,sec=none".into()).is_err());
    assert!(ok(&|s| s.host = "nas;reboot".into()).is_err());
    assert!(ok(&|s| s.password = "a\npassword=b".into()).is_err());
    assert!(ok(&|s| s.name = "../etc".into()).is_err());
    assert!(ok(&|s| (s.encrypt, s.version) = (true, Version::V1)).is_err());
    // A guest has no password.
    assert!(ok(&|s| s.user.clear()).is_ok_and(|s| s.password.is_empty()));
}

/// A guest comes by the name `guest`, and without one where that is refused.
#[test]
fn guests_have_a_name() {
    let (fake, remotes) = system("guests");
    let mounts = || {
        let mut ran = fake.ran.lock().unwrap();
        let all = ran.drain(..).filter(|l| l.contains(" mount "));
        all.map(|l| l.contains("username=guest,password=,"))
            .collect::<Vec<_>>()
    };
    let share = |name: &str| RemoteShare {
        name: name.into(),
        host: "nas".into(),
        share: "films".into(),
        ..RemoteShare::default()
    };
    remotes.save(share("one"), None).unwrap();
    assert_eq!(mounts(), [true]);
    *fake.nameless.lock().unwrap() = true;
    remotes.save(share("two"), None).unwrap();
    assert_eq!(mounts(), [true, false]);
    // Another reason is not tried twice.
    *fake.away.lock().unwrap() = true;
    let _ = remotes.save(share("three"), None);
    assert_eq!(mounts(), [true]);
}

/// As the system goes down, what does not answer is taken off, systemd's own
/// `umount` of it ended first; what answers is left to systemd.
#[test]
fn let_go_as_the_system_ends() {
    let (fake, remotes) = system("ends");
    let mut quiet = |_: Level, _: &str, _: &str| panic!("nothing to tell");
    remotes.save(films(), None).unwrap();
    assert!(!remotes.system_ends());
    let since = fake.ran.lock().unwrap().len();
    let ran = || fake.ran.lock().unwrap()[since..].join("\n");
    remotes.let_go();
    assert!(!ran().contains("umount") && remotes.info().shares[0].state == State::Connected);
    *fake.away.lock().unwrap() = true;
    std::fs::create_dir_all(fake.root.join("proc/1")).unwrap();
    let line = |at: &str, addr: &str| {
        format!(
            "50 40 0:66 / /mnt/remotes/{at} rw - cifs //nas/films rw,vers=3.1.1,addr={addr},soft\n"
        )
    };
    let mounts = line("Other", "10.0.0.8") + &line("Films", "10.0.0.9");
    std::fs::write(fake.root.join("proc/1/mountinfo"), mounts).unwrap();
    remotes.let_go();
    let ran = ran();
    let at = |what: &str| ran.find(what).unwrap_or_else(|| panic!("no {what}: {ran}"));
    assert!(at("ss -K dst 10.0.0.9 dport = :445") < at("umount -f -l"));
    assert!(at("kill --signal=KILL mnt-remotes-Films.mount") < at("umount -f -l"));
    assert!(fake.mounts.lock().unwrap().is_empty());
    // Nothing is mounted any more, though it is there again.
    *fake.away.lock().unwrap() = false;
    *fake.ends.lock().unwrap() = true;
    remotes.keep_up(&mut quiet);
    assert!(fake.mounts.lock().unwrap().is_empty());
    *fake.ends.lock().unwrap() = false;
    remotes.keep_up(&mut quiet);
    assert_eq!(fake.mounts.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&fake.root);
}
