//! Stopping and starting one of the arrays beside the first, while the others
//! go on (ADR 0008). Stopped, its disks are in no share and in no use: they can
//! be taken out, or sleep. It starts again with the server, or when asked.
//!
//! The first array is not stopped by itself: shares without an array of their
//! own, Docker and the virtual machines count on it.

use super::*;

/// How long what still looks at an array may take to let go of it.
const LETS_GO: Duration = Duration::from_secs(60);

/// Looks after an array beside the first until it, or everything, stops.
pub(super) fn look_after_it(shared: &Shared<'_>, one: &whose::One, events: &mut impl FnMut(Event)) {
    let mut kept = Kept::default();
    while !shared.finished.load(Ordering::SeqCst) && !one.ended.load(Ordering::SeqCst) {
        if !look_after(shared, one, &mut kept, events) {
            thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Shared<'_> {
    /// What of an [`ActOnArray`](Request::ActOnArray) is done to a running
    /// server; the rest is answered elsewhere.
    pub(super) fn act_apart(
        &self,
        action: &str,
        array: &str,
    ) -> Option<std::result::Result<String, String>> {
        match action {
            "stop" => Some(self.stop_one(array)),
            "start" => Some(self.start_known(array)),
            _ => None,
        }
    }

    /// An array that is started has another name now.
    pub(super) fn call_anew(&self, one: Option<&whose::One>) {
        let Some((one, called)) = one.and_then(|one| Some((one, one.beside.as_ref()?))) else {
            return;
        };
        let file = crate::arrays::file_beside(&self.shares_file);
        let known = crate::arrays::ArraysFile::load(&file).unwrap_or_default();
        if let Some(name) = known.name(one.array.superblock().array_uuid) {
            *called.write().unwrap() = name.to_owned();
        }
    }

    /// The arrays, with those that are started.
    pub(super) fn list_arrays(&self, req: Request) -> Response {
        let served: Vec<String> = self.arrays().iter().map(|one| one.array.uuid()).collect();
        match crate::arrays::answer(&self.shares_file, req) {
            Ok(Response::Arrays(mut arrays)) => {
                for a in &mut arrays {
                    a.served = served.contains(&a.uuid);
                }
                Response::Arrays(arrays)
            }
            Ok(other) => other,
            Err(_) => Response::Error("not a question about arrays".into()),
        }
    }

    /// Makes a further array on disks that are not in use, and starts it
    /// beside the others.
    pub(super) fn create_another(
        &self,
        parity: Vec<PathBuf>,
        data: Vec<PathBuf>,
        erase: bool,
        unprotected: bool,
    ) -> std::result::Result<String, String> {
        self.calm()?;
        if data.is_empty() {
            return Err("choose at least one data disk".into());
        }
        if parity.is_empty() && !unprotected {
            return Err(
                "no parity disk is chosen: without one, a disk that fails takes its files with it. \
                 Choose one, or say that this is agreed to"
                    .into(),
            );
        }
        let in_use = self.array_disks();
        let mut cache = self.cache_disks();
        cache.extend(configured_cache_disks(&self.shares_file));
        let check = |disks: Vec<PathBuf>| -> std::result::Result<Vec<PathBuf>, String> {
            disks
                .iter()
                .map(|d| usable_disk(d, erase, &in_use, &cache))
                .collect()
        };
        let (parity, data) = (check(parity)?, check(data)?);
        let mut erased = parity.clone();
        erased.extend(data.iter().cloned());
        let taken = crate::arrays::taken_now(&self.shares_file, None, &erased)?;
        self.disks.forget();
        let spec = crate::array::CreateSpec {
            parity,
            data: data.clone(),
            region_size: paritas_core::format::DEFAULT_REGION_SIZE,
        };
        let sb = crate::array::create_beside(&spec, &taken).map_err(|e| e.to_string())?;
        self.disks.forget();
        crate::arrays::remember(&self.shares_file, &sb)?;
        let numbers: Vec<String> = crate::arrays::slots(&sb)
            .into_iter()
            .map(|s| member_name(Member::Data(s)))
            .collect();
        let made = format!("an array with {} is made", crate::names::list(&numbers));
        let unused: String = crate::array::unused(&sb, &data)
            .iter()
            .map(|(p, whole, used)| format!(". {}", crate::array::unused_words(p, *whole, *used)))
            .collect();
        match self.start_known(&sb.array_uuid.to_string()) {
            Ok(started) => Ok(format!("{made}. {started}{unused}")),
            Err(why) => Ok(format!("{made}, but it did not start: {why}{unused}")),
        }
    }

    /// After an array was let in, or before one is forgotten: it is started, or
    /// stopped, with that.
    pub(super) fn let_in(&self, array: &str, said: String) -> String {
        match self.start_known(array) {
            Ok(started) => started,
            Err(why) => format!("{said}. It was not started now: {why}"),
        }
    }

    /// The signatures of the filesystems of an array that is stopped by itself.
    fn signatures_of(&self, uuid: &str) -> crate::elsewhere::Signatures {
        self.options.signatures.beside(uuid)
    }

    /// Stops the array called `name`, and leaves the others alone.
    pub(super) fn stop_one(&self, name: &str) -> std::result::Result<String, String> {
        let one = self.called(name)?;
        let Some(name) = one.name() else {
            return Err(
                "the first array does not stop by itself, as the others and what runs here count \
                 on it: stop them all (paritas stop)"
                    .into(),
            );
        };
        self.calm()?;
        let slots = crate::arrays::slots(&one.array.superblock());
        let touches = |s: &crate::empty::EmptyStatus| s.share.is_some() || slots.contains(&s.slot);
        if let Some(s) = self.emptying().filter(touches) {
            if s.phase == crate::empty::Phase::Moving {
                return Err(format!(
                    "the files of {} are being moved: end that first",
                    s.disk
                ));
            }
        }
        if let Some((slot, _)) = self.fs_check_running().filter(|(s, _)| slots.contains(s)) {
            let disk = member_name(Member::Data(slot));
            return Err(format!("{disk} is being checked: that has to end first"));
        }
        let mounted = self.mounted_disks();
        for (slot, point) in mounted.iter().filter(|(s, _)| slots.contains(s)) {
            let disk = member_name(Member::Data(*slot));
            let top = crate::shares::host_path(point);
            if let Some(why) = self.guests_on(&disk, &top).into_iter().next() {
                return Err(why);
            }
        }
        // Nothing is added to it from here on.
        let adding = one.adding.try_lock();
        let _adding = adding.map_err(|_| "a disk is being added to it: wait a moment")?;
        let _waiting = self.snapshots_wait();
        // Out of the shares, then unmounted: put back if anything fails.
        self.leaving.lock().unwrap().extend(&slots);
        self.sync_shares_quietly();
        let devices = self.devices();
        let its: Vec<(usize, PathBuf)> = devices
            .into_iter()
            .filter(|(s, _)| slots.contains(s))
            .collect();
        let gone = its.iter().try_for_each(|(slot, path)| {
            for point in crate::fs::mount_points(&device_name(path)) {
                unmount_busy(&point)?;
            }
            match held_exclusively(&locking::inner(path)) {
                true => Err(format!("{} is held open", member_name(Member::Data(*slot)))),
                false => Ok(()),
            }
        });
        let uuid = one.array.uuid();
        let signatures = self.signatures_of(&uuid);
        let gone = gone.and_then(|()| {
            signatures.keep(&uuid, &self.readable(&its));
            its.iter()
                .try_for_each(|(slot, path)| self.let_go(*slot, path))
        });
        if let Err(why) = gone {
            // Not stopped after all.
            signatures.changed(&uuid, &[]);
            self.leaving.lock().unwrap().retain(|s| !slots.contains(s));
            for (slot, path) in &its {
                if let Err(e) = self.probe_and_mount(*slot, path) {
                    let disk = member_name(Member::Data(*slot));
                    eprintln!("paritasd: {disk} is not mounted again: {e}");
                }
            }
            self.sync_shares_quietly();
            // Not a program of the user's, and not to be closed by them.
            let why = match why.contains(" in use by mergerfs") {
                true => {
                    "a file is open in one of its shares, by a program, a container or another \
                         computer: close it first"
                        .into()
                }
                false => why,
            };
            return Err(format!("{name} goes on: {why}"));
        }
        for (_, point) in mounted.iter().filter(|(s, _)| slots.contains(s)) {
            let _ = std::fs::remove_dir(crate::shares::host_path(point));
        }
        // From here on nobody finds it, and its own threads end.
        one.ended.store(true, Ordering::SeqCst);
        let is_it = |o: &Arc<whose::One>| Arc::ptr_eq(o, &one);
        self.beside.write().unwrap().retain(|o| !is_it(o));
        self.devices
            .write()
            .unwrap()
            .retain(|(s, _)| !slots.contains(s));
        for slot in &slots {
            self.filesystems.lock().unwrap().remove(slot);
            self.fs_checks.lock().unwrap().remove(slot);
        }
        self.leaving.lock().unwrap().retain(|s| !slots.contains(s));
        drop(_adding);
        self.note_served();
        self.disks.forget();
        one.serving.end_all();
        one.checks.save_now();
        // Whoever looked it up before is done with it soon.
        let since = Instant::now();
        let mut one = one;
        let array = loop {
            one = match Arc::try_unwrap(one) {
                Ok(one) => {
                    let array = Arc::clone(&one.array);
                    drop(one);
                    break Arc::into_inner(array);
                }
                Err(one) if since.elapsed() < LETS_GO => one,
                // Not lost: its bitmap says what was being written, as after a
                // crash, and the next start puts parity right there.
                Err(_) => break None,
            };
            thread::sleep(Duration::from_millis(50));
        };
        let array = array.ok_or_else(|| {
            format!("{name} is not in use any more, but could not be closed cleanly: its next start checks what was written last")
        })?;
        array.stop().map_err(|e| format!("{name}: {e}"))?;
        self.disks.forget();
        let said = format!("{name} is stopped: its disks are in no share, and can be taken out");
        eprintln!("paritasd: {said}");
        Ok(format!("{said}. It starts again with the server"))
    }

    /// Whether something is under way that needs all disks as they are.
    fn calm(&self) -> std::result::Result<(), String> {
        if !self.ready.load(Ordering::SeqCst) {
            return Err(self.not_ready());
        }
        if self.stopping() {
            return Err("the arrays are stopping".into());
        }
        if self.options.mover.is_running() || self.mover_wanted.load(Ordering::SeqCst) {
            return Err("the cache's mover is running: stop it, or wait for it, first".into());
        }
        if self.formatting.lock().unwrap().is_some() {
            return Err("a disk is being formatted: that has to end first".into());
        }
        Ok(())
    }

    /// Starts the array called `name`, or with that UUID, which is known.
    pub(super) fn start_known(&self, name: &str) -> std::result::Result<String, String> {
        self.calm()?;
        let file = crate::arrays::file_beside(&self.shares_file);
        let known = crate::arrays::ArraysFile::load(&file)?;
        let is = |k: &&crate::arrays::Known| k.uuid == name || k.name.eq_ignore_ascii_case(name);
        let known = known.arrays.iter().find(is).cloned();
        let known = known.ok_or_else(|| {
            format!("no array called {name} is known: let it in first (paritas array add)")
        })?;
        let mut served = self.arrays().into_iter();
        if served.any(|one| one.array.uuid() == known.uuid) {
            return Err(format!("{} is started already", known.name));
        }
        // One at a time: two could have the same numbers.
        let _one = self.starting_one.lock().unwrap();
        let in_use = self.array_disks();
        let mut disks = crate::scan::candidates().map_err(|e| e.to_string())?;
        disks.retain(|d| !in_use.contains(d));
        let found = crate::arrays::found(&crate::scan::probe_all(&disks));
        let its = |a: &crate::arrays::FoundArray| a.superblock.array_uuid.to_string() == known.uuid;
        let found = found.into_iter().find(its);
        let found = found.ok_or_else(|| format!("none of the disks of {} is there", known.name))?;
        for one in self.arrays() {
            let both = crate::arrays::clash(&one.array.superblock(), &found.superblock);
            if let Some(n) = both.first() {
                return Err(format!(
                    "{} has a disk {n}, as another array has: they cannot be served together",
                    known.name
                ));
            }
        }
        let name = known.name;
        let array = whose::start_one(&name, found.superblock.array_uuid, &found.disks)?;
        match self.serve_one(array, name.clone()) {
            Ok(()) => {
                let said = format!("{name} is started: its disks are in the shares");
                eprintln!("paritasd: {said}");
                Ok(said)
            }
            Err(why) => Err(format!("{name} was not started: {why}")),
        }
    }

    /// Serves `array`, which was started just now, beside the others.
    fn serve_one(&self, array: Array, name: String) -> std::result::Result<(), String> {
        let slots = prepare(&array, self.options, &mut |event| {
            if let Event::Error(e) = event {
                eprintln!("paritasd: {e}");
            }
        });
        let array = Arc::new(array);
        let serving = adding::Serving {
            array: Arc::clone(&array),
            queues: self.main.serving.queues,
            threads: Mutex::default(),
        };
        let one = whose::One::new(array, serving, Some(name), &self.options.checks);
        let one = Arc::new(one);
        let mut failed = None;
        for info in &slots {
            let (ready, is_ready) = mpsc::channel();
            let served = one.serving.serve(*info, false, ready);
            let served = served.and_then(|()| match is_ready.recv() {
                Ok(done) => done.map(drop),
                Err(_) => Err(Error::State("its device did not start".into())),
            });
            if let Err(e) = served {
                failed = Some(format!("{}: {e}", member_name(Member::Data(info.slot))));
                break;
            }
        }
        if let Some(why) = failed {
            one.serving.end_all();
            if let Some(one) = Arc::into_inner(one) {
                let array = Arc::clone(&one.array);
                drop(one);
                if let Some(Err(e)) = Arc::into_inner(array).map(Array::stop) {
                    eprintln!("paritasd: {e}");
                }
            }
            return Err(why);
        }
        let mut its: Vec<(usize, PathBuf)> = Vec::new();
        for info in &slots {
            its.push((info.slot, format!("/dev/ublkb{}", info.slot).into()));
        }
        let uuid = one.array.uuid();
        let changed = self
            .signatures_of(&uuid)
            .changed(&uuid, &self.readable(&its));
        {
            let mut all = self.devices.write().unwrap();
            all.extend(its.iter().cloned());
            all.sort_unstable();
        }
        self.beside.write().unwrap().push(Arc::clone(&one));
        self.note_served();
        self.remember_array(&one);
        self.disks.forget();
        if !changed.is_empty() {
            self.changed_elsewhere(&one, &changed);
        }
        for (slot, path) in &its {
            if let Err(e) = self.probe_and_mount(*slot, path) {
                eprintln!("paritasd: {}: {e}", member_name(Member::Data(*slot)));
            }
        }
        self.sync_shares_quietly();
        // Its threads are made where the others' were.
        self.hire
            .send(one)
            .map_err(|_| "the arrays are stopping".to_owned())
    }
}
