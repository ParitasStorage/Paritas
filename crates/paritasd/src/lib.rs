//! The Paritas array daemon's library: everything that touches real disks.
//!
//! - [`device`]: positional, direct I/O on a block device (or a plain file in tests);
//! - [`deadline`]: giving up on device I/O that hangs;
//! - [`gpt`]: reading and writing GPT partition tables;
//! - [`member`]: a member disk's layout, and its superblocks and bitmap on disk;
//! - [`scan`]: finding member disks by their superblocks;
//! - [`array`]: creating an array and inspecting one from the disks found;
//! - [`runtime`]: a started array: start-up, crash resync, member operations and stop.
//!
//! The logic these build on (formats, assembly, parity) lives in `paritas-core`.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

pub mod announce;
pub mod array;
pub mod arrays;
pub mod cache;
pub mod catch_up;
pub mod certificate;
pub mod change;
pub mod check;
pub mod console;
pub mod control;
pub mod converting;
pub mod crypt;
pub mod damage;
pub mod deadline;
pub mod device;
pub mod diagnostics;
pub mod docker;
pub mod docker_images;
pub mod docker_objects;
pub mod docker_registries;
pub mod docker_updates;
pub mod download;
pub mod elsewhere;
pub mod empty;
pub mod erase;
#[cfg(target_os = "linux")]
pub mod errands;
pub mod error;
pub mod exports;
pub mod files;
pub mod fs;
pub mod fscheck;
pub mod gpt;
#[cfg(target_os = "linux")]
pub mod hands;
pub mod hardware;
pub mod health;
pub mod history;
pub mod hotplug;
pub mod logs;
pub mod member;
pub mod mend;
pub mod mirror;
pub mod mirror_backup;
pub mod names;
pub mod notify;
pub mod open_files;
pub mod pace;
pub mod packages;
pub mod plans;
pub mod pools;
pub mod prefs;
pub mod quiet;
pub mod record;
pub mod remotes;
pub mod runtime;
pub mod sas;
pub mod scan;
pub mod self_tests;
#[cfg(target_os = "linux")]
pub mod serve;
pub mod settings_format;
pub mod shares;
pub mod sizes;
pub mod snapshots;
pub mod spindown;
pub mod spinup;
pub mod stick;
pub mod stick_copy;
pub mod sums;
pub mod suspect;
pub mod system;
pub mod tailscale;
pub mod topology;
pub mod totp;
pub mod transfers;
pub mod undelete;
pub mod units;
pub mod update;
pub mod ups;
pub mod usage;
pub mod users;
pub mod vm_nics;
pub mod vm_pci;
pub mod vm_templates;
pub mod vm_tools;
pub mod vm_usb;
pub mod vms;
pub mod web_users;

pub mod acme;
pub mod acting;
mod aligned;
pub mod allowlist;
mod chunkio;
mod fault;
#[cfg(test)]
mod hostile;
pub mod hotspot;
mod random;
pub mod wifi;
pub mod words;
pub mod xts;

pub use error::{Error, Result};
