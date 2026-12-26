//! Which disks the server uses, and for what: the array's and the cache's
//! are in use, and every other one can be shown, erased or added. One place
//! answers it, for the one array that is served now and for several later
//! (ADR 0008).

use super::*;
use crate::control::DiskInfo;

impl Shared<'_> {
    /// The disks of what is served.
    pub(super) fn array_disks(&self) -> Vec<PathBuf> {
        self.array.devices().into_iter().map(|(_, p)| p).collect()
    }

    /// Those, and the cache's as it is mounted.
    pub(super) fn disks_in_use(&self) -> Vec<PathBuf> {
        let mut disks = self.array_disks();
        disks.extend(self.cache_disks());
        disks
    }

    /// Those, and a cache that is set up and could not be mounted: before a
    /// disk is written to.
    pub(super) fn disks_to_spare(&self) -> Vec<PathBuf> {
        let mut disks = self.disks_in_use();
        disks.extend(configured_cache_disks(&self.shares_file));
        disks
    }

    /// The disks that are connected other than `in_use`, with what is on them.
    pub(super) fn others(&self, in_use: &[PathBuf]) -> std::result::Result<Vec<DiskInfo>, String> {
        let sb = self.array.superblock();
        crate::scan::inventory(Some(&sb), in_use).map_err(|e| e.to_string())
    }
}
