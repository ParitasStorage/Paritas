//! A disk added while the array is served: it is taken into the array (see
//! [`crate::runtime::Array::add_data_disk`]), and a data disk gets a device
//! of its own beside the others, which go on undisturbed.

use super::*;

/// The threads that serve the slots' devices, and what new ones need.
pub(super) struct Serving {
    pub(super) array: Arc<Array>,
    pub(super) queues: u16,
    pub(super) threads: Mutex<BTreeMap<usize, thread::JoinHandle<()>>>,
}

impl Serving {
    /// Starts serving a slot. Its device is there once `ready` says so.
    pub(super) fn serve(
        &self,
        info: SlotInfo,
        taken: bool,
        ready: mpsc::Sender<Result<u32>>,
    ) -> Result<()> {
        let (array, queues) = (self.array.clone(), self.queues);
        let thread = thread::Builder::new()
            .name(format!("ublk-slot{}", info.slot))
            .spawn(move || serve_slot(array, info, queues, taken, ready))
            .map_err(|e| Error::State(format!("cannot start a thread: {e}")))?;
        self.threads.lock().unwrap().insert(info.slot, thread);
        Ok(())
    }

    /// Removes a slot's device, and waits until it is gone.
    fn end(&self, slot: usize) {
        if let Ok(ctrl) = UblkCtrl::new_simple(slot as i32) {
            let _ = ctrl.kill_dev();
        }
        let thread = self.threads.lock().unwrap().remove(&slot);
        if let Some(t) = thread {
            let _ = t.join();
        }
    }

    /// Removes every device.
    pub(super) fn end_all(&self) {
        let threads = std::mem::take(&mut *self.threads.lock().unwrap());
        for &slot in threads.keys() {
            if let Ok(ctrl) = UblkCtrl::new_simple(slot as i32) {
                let _ = ctrl.kill_dev();
            }
        }
        for t in threads.into_values() {
            let _ = t.join();
        }
    }
}

impl Shared<'_> {
    /// Adds `disk` as a data disk, or as a parity disk, while the array is
    /// used.
    pub(super) fn add_disk(
        &self,
        disk: &Path,
        erase: bool,
        parity: bool,
    ) -> std::result::Result<String, String> {
        if !self.ready.load(Ordering::SeqCst) {
            return Err("the disks are still being mounted: try again in a moment".into());
        }
        let _one = self
            .main
            .adding
            .try_lock()
            .map_err(|_| "another disk is being added: wait a moment")?;
        if self.stopping() {
            return Err("the array is stopping".into());
        }
        if self.main.array.swapping().is_some() {
            return Err(
                "a disk is being changed for another: that has to end first, or be ended".into(),
            );
        }
        let in_use = self.array_disks();
        let mut cache = self.cache_disks();
        cache.extend(configured_cache_disks(&self.shares_file));
        let real = std::fs::canonicalize(disk).unwrap_or_else(|_| disk.to_path_buf());
        if in_use.contains(&real) {
            return Err(format!("{} is already in the array", disk.display()));
        }
        let disk = usable_disk(disk, erase, &in_use, &cache)?;
        self.disks.forget();
        let ours = Some(self.main.array.superblock().array_uuid);
        let taken = crate::arrays::taken_now(&self.shares_file, ours, &[])?;
        let dev = BlockDevice::open(&disk, true).map_err(|e| e.to_string())?;
        let added = if parity {
            self.main.array.add_parity_disk(dev)
        } else {
            self.main.array.add_data_disk_beside(dev, &taken)
        }
        .map_err(|e| e.to_string())?;
        self.disks.forget();
        let said = added.words_while_served(&disk);
        eprintln!("paritasd: {said}");
        self.remember_array();
        if let Member::Data(slot) = added.member {
            self.serve_added(slot).map_err(|e| {
                format!(
                    "{} is in the array now, but cannot be used before the array was stopped and \
                     started: {e}",
                    member_name(added.member)
                )
            })?;
        }
        Ok(said)
    }

    /// Keeps with the settings which numbers the array's disks have, for when
    /// they are not connected and another array gets a disk.
    pub(super) fn remember_array(&self) {
        let sb = self.main.array.superblock();
        if let Err(e) = crate::arrays::remember(&self.shares_file, &sb) {
            eprintln!("paritasd: the array's name and numbers were not kept: {e}");
        }
    }

    /// Makes the device of a slot that is new.
    fn serve_added(&self, slot: usize) -> std::result::Result<(), String> {
        // That of a disk taken out before, which had the number.
        if self.devices().iter().any(|(s, _)| *s == slot) {
            self.main.serving.end(slot);
            self.devices.write().unwrap().retain(|(s, _)| *s != slot);
        }
        self.filesystems.lock().unwrap().remove(&slot);
        self.fs_checks.lock().unwrap().remove(&slot);
        let slots = self.main.array.data_slots();
        let info = *slots
            .iter()
            .find(|i| i.slot == slot)
            .ok_or("it is not in the array")?;
        let (ready, is_ready) = mpsc::channel();
        self.main
            .serving
            .serve(info, false, ready)
            .map_err(|e| e.to_string())?;
        match is_ready.recv() {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(e.to_string()),
            Err(_) => return Err("its device did not start".into()),
        }
        let path = PathBuf::from(format!("/dev/ublkb{slot}"));
        let mut all = self.devices.write().unwrap();
        all.push((slot, path.clone()));
        all.sort_unstable();
        let served: Vec<SlotInfo> = slots
            .into_iter()
            .filter(|i| all.iter().any(|(s, _)| *s == i.slot))
            .collect();
        drop(all);
        // From now on it is one of the array's.
        self.leaving.lock().unwrap().remove(&slot);
        takeover::note(&self.main.array, &served);
        if let Err(e) = self.probe_and_mount(slot, &path) {
            eprintln!("paritasd: {}: {e}", member_name(Member::Data(slot)));
        }
        Ok(())
    }
}
