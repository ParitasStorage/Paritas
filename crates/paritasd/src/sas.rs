//! SAS cards (HBAs) with an LSI/Broadcom chip: what they are, and updating
//! their firmware with Broadcom's own programs, `sas2flash` and `sas3flash`.
//!
//! What a card is (model, chip, firmware, address) its driver, `mpt3sas`,
//! tells: nothing of Broadcom's is needed for that.
//!
//! The programs and the firmware are Broadcom's, under terms that do not let
//! others hand them on, so Paritas does not have them: the user downloads
//! them and puts them in a folder of a share. [`Sas::take`] knows each by
//! what is in it, and keeps it on the USB stick, as the array is stopped
//! while a card is updated.
//!
//! An update is refused unless the array is stopped, nothing behind the card
//! is mounted, and the firmware is whole and for the card's chip. The
//! firmware there is saved first. The program makes checks of its own
//! (including that IT firmware does not replace IR firmware or the other way
//! round, which it cannot do on Linux), writes the new firmware beside the old, reads it
//! back, and only then has the card use it: one that fails leaves the old.
//! Nothing here overrides its checks, or erases a card.

use crate::docker::Programs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Where the files are kept: on the stick, apart from the settings, so not
/// in their backups.
pub const DEFAULT_KEPT: &str = "/boot/sas";
/// Where the firmware cards had is saved, in there.
const SAVED: &str = "saved";
/// Where a program is run from, in memory.
const WORK: &str = "/run/paritas/sas";
const UNIT: &str = "paritas-sas-update";
/// The largest file taken, and the most looked at in a folder.
const MAX_FILE: u64 = 48 << 20;
const MAX_ENTRIES: usize = 500;

/// Said where it is not managed.
pub const NOT_MANAGED: &str = "SAS cards are updated by Paritas on the Paritas OS only";

/// A SAS card.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SasCard {
    /// Its PCI address: `0000:01:00.0`.
    pub slot: String,
    /// Its name: `SAS9211-8i`.
    pub model: String,
    /// Its chip: `SAS2008`.
    pub chip: String,
    /// Which program is for it: 2 (`sas2flash`) or 3 (`sas3flash`); none for
    /// a newer one, which neither knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u8>,
    /// The firmware's version: `20.00.07.00`.
    pub firmware: String,
    /// Its boot BIOS's version, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bios: Option<String>,
    /// Its SAS address: `500605b0012345678`.
    pub address: String,
    /// Its assembly number, and its serial number, as the maker wrote them.
    pub assembly: String,
    /// See `assembly`.
    pub serial: String,
    /// The disks behind it: `sda`.
    #[serde(default)]
    pub disks: Vec<String>,
}

/// What a file is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum What {
    /// `sas2flash` (2) or `sas3flash` (3).
    Program {
        /// Which.
        generation: u8,
    },
    /// Firmware.
    Firmware {
        /// The chips it is for: `SAS2008`, or a family of them.
        chips: String,
        /// `IT` (plain disks, what Paritas wants) or `IR` (RAID).
        mode: String,
        /// `20.00.07.00`.
        version: String,
        /// The chip family's number in it.
        family: u8,
    },
    /// The boot BIOS, or its UEFI counterpart: only needed to start from a
    /// disk behind the card.
    Bios,
}

/// A file of Broadcom's that is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SasFile {
    /// Its name.
    pub name: String,
    /// Its size.
    pub bytes: u64,
    /// What it is.
    #[serde(flatten)]
    pub what: What,
}

/// An update of a card, under way or the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    /// The card's PCI address.
    pub slot: String,
    /// What it does, or did last.
    pub step: String,
    /// Whether it is under way.
    pub running: bool,
    /// What came of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<String>,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What the program printed.
    #[serde(default)]
    pub log: String,
}

/// The cards, the files, and what is done with them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SasInfo {
    /// Why cards cannot be updated here, if they cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The cards.
    pub cards: Vec<SasCard>,
    /// The files kept.
    pub files: Vec<SasFile>,
    /// The firmware saved from cards, by file name.
    #[serde(default)]
    pub saved: Vec<String>,
    /// Whether the array is started, so that no card can be updated now.
    pub array_started: bool,
    /// The update under way, or the last one since the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Update>,
}

/// The first line of the file `at`, with nothing unprintable.
fn word(at: &Path) -> Option<String> {
    let text = std::fs::read_to_string(at).ok()?;
    let line: String = text
        .lines()
        .next()?
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    Some(line.trim().to_string()).filter(|l| !l.is_empty())
}

/// A chip's generation, by its name: `SAS2008` is of the second.
fn generation(chip: &str) -> Option<u8> {
    let number: u32 = chip
        .strip_prefix("SAS")?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()?;
    match number {
        2000..=2999 => Some(2),
        // The 33xx are 3224 and the like; 34xx and up have another program.
        3000..=3399 => Some(3),
        _ => None,
    }
}

/// The firmware's number for a chip's family, as its header has it.
fn family(chip: &str) -> Option<u8> {
    match chip.strip_prefix("SAS")?.get(..4)? {
        "2004" | "2008" | "2108" | "2116" => Some(0x13),
        "2208" | "2308" => Some(0x14),
        "3004" | "3008" | "3108" => Some(0x21),
        "3216" | "3224" | "3316" | "3324" => Some(0x28),
        _ => None,
    }
}

/// The chips of a family, for people.
fn chips(family: u8) -> Option<&'static str> {
    Some(match family {
        0x13 => "SAS2004, SAS2008, SAS2108 or SAS2116",
        0x14 => "SAS2208 or SAS2308",
        0x21 => "SAS3004, SAS3008 or SAS3108",
        0x28 => "SAS3216, SAS3224, SAS3316 or SAS3324",
        _ => return None,
    })
}

/// The cards that `mpt3sas` drives, by the system's `/sys`.
pub fn cards_at(sys: &Path) -> Vec<SasCard> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(sys.join("class/scsi_host"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = entry.path();
        let get = |name: &str| word(&dir.join(name));
        // Only its driver has these.
        let (Some(chip), Some(firmware)) = (get("version_product"), get("version_fw")) else {
            continue;
        };
        // …/pci0000:00/0000:00:01.0/0000:01:00.0/host4/scsi_host/host4
        let Some(slot) = std::fs::canonicalize(&dir).ok().and_then(|p| {
            p.ancestors()
                .filter_map(|a| a.file_name()?.to_str())
                .find(|n| pci(n).is_some())
                .map(str::to_string)
        }) else {
            continue;
        };
        let chip = chip.trim_start_matches("LSI").to_string();
        let model = get("board_name").unwrap_or_else(|| chip.clone());
        out.push(SasCard {
            generation: generation(&chip),
            model,
            chip,
            firmware,
            bios: get("version_bios").filter(|v| v != "00.00.00.00"),
            address: get("host_sas_address")
                .unwrap_or_default()
                .trim_start_matches("0x")
                .to_string(),
            assembly: get("board_assembly").unwrap_or_default(),
            serial: get("board_tracer").unwrap_or_default(),
            disks: disks_behind(sys, &slot),
            slot,
        });
    }
    out.sort_by(|a, b| a.slot.cmp(&b.slot));
    out
}

/// The disks reached through the PCI device `slot`.
fn disks_behind(sys: &Path, slot: &str) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(sys.join("block"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            std::fs::canonicalize(e.path())
                .is_ok_and(|p| p.components().any(|c| c.as_os_str() == slot))
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    out.sort();
    out
}

/// A PCI address's parts: `0000:01:00.0`, or as Broadcom's programs print
/// it, `00:01:00:00` (both in hexadecimal).
fn pci(text: &str) -> Option<[u32; 4]> {
    let parts: Vec<&str> = text.split([':', '.']).collect();
    if parts.len() != 4 {
        return None;
    }
    let mut out = [0; 4];
    for (o, p) in out.iter_mut().zip(parts) {
        if p.is_empty() || p.len() > 4 {
            return None;
        }
        *o = u32::from_str_radix(p, 16).ok()?;
    }
    Some(out)
}

/// Which of the cards that `-listall` printed is at `slot`: its number.
///
/// ```text
/// Num   Ctlr            FW Ver        NVDATA        x86-BIOS         PCI Addr
/// 0  SAS2008(B2)     20.00.07.00    14.01.00.08    07.39.02.00     00:01:00:00
/// ```
fn number(listed: &str, slot: &str) -> Option<(String, String)> {
    let at = pci(slot)?;
    listed.lines().find_map(|l| {
        let words: Vec<&str> = l.split_whitespace().collect();
        let (first, last) = (words.first()?, words.last()?);
        let is = words.len() >= 5
            && first.len() <= 2
            && u32::from_str_radix(first, 16).is_ok()
            && last.contains(':')
            && pci(last) == Some(at);
        is.then(|| (first.to_string(), words[2].to_string()))
    })
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// What a file of Broadcom's is, by what is in it (`None`: none of them), or
/// why it cannot be used. Firmware's header is that of the kernel's
/// `mpi2_image.h`.
pub fn what_is(b: &[u8]) -> Option<Result<What, String>> {
    if b.starts_with(b"\x7fELF") {
        let has = |w: &[u8]| b.windows(w.len()).any(|x| x.eq_ignore_ascii_case(w));
        // The later one's text may name the earlier.
        let generation = if has(b"sas3flash") {
            3
        } else if has(b"sas2flash") {
            2
        } else {
            return None;
        };
        // An x86 program (32 or 64 bits), not that for another processor.
        return Some(match b.get(18..20) {
            Some([3 | 62, 0]) => Ok(What::Program { generation }),
            _ => Err("it is for another processor: take the one for Linux x64".into()),
        });
    }
    if le32(b, 4) == Some(0x5AFA_A55A)
        && le32(b, 8) == Some(0xA55A_FAA5)
        && le32(b, 12) == Some(0x5AA5_5AFA)
    {
        return Some(firmware(b));
    }
    // A PCI option ROM of LSI's (vendor 1000): 55 AA, and its data's place.
    if b.starts_with(&[0x55, 0xAA]) {
        let at = usize::from(u16::from_le_bytes([*b.get(0x18)?, *b.get(0x19)?]));
        let data = b.get(at..at + 6)?;
        return (data.starts_with(b"PCIR") && data[4..] == [0x00, 0x10]).then_some(Ok(What::Bios));
    }
    None
}

fn firmware(b: &[u8]) -> Result<What, String> {
    let short = || "it is cut short: download it again".to_string();
    let product = le32(b, 0x20).ok_or_else(short)? >> 16;
    let version = le32(b, 0x14).ok_or_else(short)?.to_be_bytes();
    let size = le32(b, 0x2C).ok_or_else(short)? as usize;
    if size < 0x100 || size % 4 != 0 || size > b.len() {
        return Err(short());
    }
    let sum = b[..size].chunks_exact(4).fold(0u32, |s, w| {
        s.wrapping_add(u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
    });
    if sum != 0 {
        return Err("it is damaged (its checksum is wrong): download it again".into());
    }
    let family = (product & 0xFF) as u8;
    let mode = match product & 0x0F00 {
        0x0200 => "IT",
        0x0700 => "IR",
        _ => return Err("it is firmware of another kind than IT or IR".into()),
    };
    let chips = chips(family).ok_or("it is for a chip that is not updated from here")?;
    Ok(What::Firmware {
        chips: chips.into(),
        mode: mode.into(),
        version: format!(
            "{:02}.{:02}.{:02}.{:02}",
            version[0], version[1], version[2], version[3]
        ),
        family,
    })
}

/// Whether `name` is a plain file name that FAT can hold.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-+ ()".contains(c))
}

/// SAS cards, for the server.
#[derive(Clone)]
pub struct Sas {
    /// Where the files are kept; `None` where it is not managed.
    kept: Option<PathBuf>,
    programs: Arc<dyn Programs>,
    update: Arc<Mutex<Option<Update>>>,
}

impl Default for Sas {
    /// Not managed: every change is refused.
    fn default() -> Sas {
        Sas::new(None)
    }
}

impl std::fmt::Debug for Sas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sas")
            .field("kept", &self.kept)
            .finish_non_exhaustive()
    }
}

/// Answers a request about SAS cards, or gives it back.
pub fn answer(
    sas: &Sas,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::Sas => Response::Sas(Box::new(sas.info())),
        Request::TakeSasFiles { folder } => done(sas.take(&folder)),
        Request::RemoveSasFile { name } => done(sas.remove(&name)),
        Request::UpdateSasCard {
            slot,
            firmware,
            bios,
        } => done(sas.start_update(&slot, &firmware, bios.as_deref())),
        // The card must not be used, nor the server go away, meanwhile.
        Request::Start { .. } | Request::Create { .. } | Request::AddDisk { .. } if sas.busy() => {
            Response::Error("a SAS card is being updated: wait until that is done".into())
        }
        other => return Err(Box::new(other)),
    })
}

impl Sas {
    /// SAS cards, with their files in `kept` (`None`: not managed here).
    pub fn new(kept: Option<PathBuf>) -> Sas {
        Sas::with_programs(kept, crate::docker::system_programs().into())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(kept: Option<PathBuf>, programs: Arc<dyn Programs>) -> Sas {
        Sas {
            kept,
            programs,
            update: Arc::default(),
        }
    }

    fn host(&self, path: &str) -> PathBuf {
        self.programs.host(Path::new(path))
    }

    /// Whether a card is being updated.
    pub fn busy(&self) -> bool {
        self.update
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|u| u.running)
    }

    /// Whether the array's devices are there.
    fn array_started(&self) -> bool {
        std::fs::read_dir(self.host("/sys/block"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("ublkb"))
    }

    fn files(&self) -> Vec<SasFile> {
        let Some(kept) = &self.kept else {
            return Vec::new();
        };
        let mut out: Vec<SasFile> = std::fs::read_dir(kept)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let m = e.metadata().ok().filter(|m| m.is_file())?;
                if m.len() > MAX_FILE || !plain_name(&name) {
                    return None;
                }
                let what = what_is(&std::fs::read(e.path()).ok()?)?.ok()?;
                Some(SasFile {
                    name,
                    bytes: m.len(),
                    what,
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// The cards, the files, and what is done with them.
    pub fn info(&self) -> SasInfo {
        let mut saved: Vec<String> = self
            .kept
            .iter()
            .flat_map(|k| std::fs::read_dir(k.join(SAVED)))
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        saved.sort();
        SasInfo {
            unavailable: self.kept.is_none().then(|| NOT_MANAGED.to_string()),
            cards: cards_at(&self.host("/sys")),
            files: self.files(),
            saved,
            array_started: self.array_started(),
            update: self.update.lock().unwrap().clone(),
        }
    }

    /// Takes Broadcom's files from a folder of a share or a disk.
    pub fn take(&self, folder: &str) -> Result<String, String> {
        let kept = self.kept.as_ref().ok_or(NOT_MANAGED)?;
        let given = folder.trim().trim_end_matches('/');
        if !given.starts_with("/mnt/") {
            return Err(
                "give a folder in a share or on a disk, such as /mnt/user/media/sas".into(),
            );
        }
        let not = |e: std::io::Error| format!("{given}: {e}");
        let at = std::fs::canonicalize(self.host(given)).map_err(not)?;
        // Not elsewhere, by a link.
        let mnt = std::fs::canonicalize(self.host("/mnt")).map_err(not)?;
        if !at.starts_with(&mnt) || !at.is_dir() {
            return Err(format!("{given} is not a folder in a share or on a disk"));
        }
        let (mut took, mut wrong) = (Vec::new(), Vec::new());
        for e in std::fs::read_dir(&at)
            .map_err(not)?
            .flatten()
            .take(MAX_ENTRIES)
        {
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            // `file_type` does not follow links.
            let plain = e.file_type().is_ok_and(|t| t.is_file());
            if !plain || e.metadata().map_or(true, |m| m.len() > MAX_FILE) {
                continue;
            }
            let bytes = std::fs::read(e.path()).map_err(|e| format!("{name}: {e}"))?;
            match what_is(&bytes) {
                None => {}
                Some(Err(why)) => wrong.push(format!("{name}: {why}")),
                Some(Ok(_)) if !plain_name(&name) => wrong.push(format!(
                    "{name}: give it a name of plain letters and digits"
                )),
                Some(Ok(_)) => {
                    std::fs::create_dir_all(kept)
                        .and_then(|()| crate::record::save(&kept.join(&name), &bytes))
                        .map_err(|e| format!("{name} was not kept on the stick: {e}"))?;
                    // A record's second copy is not wanted of these.
                    let _ = std::fs::remove_file(crate::record::tmp_of(&kept.join(&name)));
                    took.push(name);
                }
            }
        }
        took.sort();
        let wrong = wrong.join("; ");
        if took.is_empty() {
            return Err(if wrong.is_empty() {
                "nothing of Broadcom's is in it: unpack the downloaded .zip files there, and give \
                 the folder that has sas2flash or sas3flash, or the .bin of the firmware"
                    .into()
            } else {
                wrong
            });
        }
        Ok(format!(
            "taken: {}{}{wrong}",
            took.join(", "),
            if wrong.is_empty() {
                ""
            } else {
                ". Not taken: "
            }
        ))
    }

    /// Forgets a file that was taken.
    pub fn remove(&self, name: &str) -> Result<String, String> {
        let kept = self.kept.as_ref().ok_or(NOT_MANAGED)?;
        if self.busy() {
            return Err("a SAS card is being updated: wait until that is done".into());
        }
        if !self.files().iter().any(|f| f.name == name) {
            return Err(format!("there is no file {name}"));
        }
        std::fs::remove_file(kept.join(name)).map_err(|e| format!("{name}: {e}"))?;
        Ok(format!("{name} is removed"))
    }

    /// Whether anything on a disk behind the card is mounted: what.
    fn in_use(&self, card: &SasCard) -> Option<String> {
        let mounts = std::fs::read_to_string(self.host("/proc/1/mounts")).unwrap_or_default();
        mounts.lines().find_map(|l| {
            let mut words = l.split(' ');
            let (dev, on) = (words.next()?.strip_prefix("/dev/")?, words.next()?);
            card.disks
                .iter()
                .any(|d| dev == d || dev.strip_prefix(d.as_str()).is_some_and(is_part))
                .then(|| format!("{dev} (at {on})"))
        })
    }

    /// Starts updating the card at `slot` with the firmware kept as
    /// `firmware`, and its boot BIOS with `bios`.
    pub fn start_update(
        &self,
        slot: &str,
        firmware: &str,
        bios: Option<&str>,
    ) -> Result<String, String> {
        let kept = self.kept.clone().ok_or(NOT_MANAGED)?;
        let info = self.info();
        let card = info
            .cards
            .iter()
            .find(|c| c.slot == slot)
            .cloned()
            .ok_or_else(|| format!("there is no SAS card at {slot}"))?;
        let find = |name: &str| {
            info.files
                .iter()
                .find(|f| f.name == name)
                .ok_or_else(|| format!("there is no file {name}"))
        };
        let What::Firmware {
            chips,
            version,
            family: for_family,
            ..
        } = &find(firmware)?.what
        else {
            return Err(format!("{firmware} is not firmware"));
        };
        if family(&card.chip) != Some(*for_family) {
            return Err(format!(
                "{firmware} is for a card with a {chips}, and this one has a {}",
                card.chip
            ));
        }
        if let Some(b) = bios {
            if find(b)?.what != What::Bios {
                return Err(format!("{b} is not a boot BIOS"));
            }
        }
        let program = info
            .files
            .iter()
            .find(|f| matches!(f.what, What::Program { generation } if Some(generation) == card.generation))
            .map(|f| f.name.clone())
            .ok_or_else(|| {
                format!(
                    "the program for this card is not here yet: sas{}flash, from Broadcom",
                    card.generation.unwrap_or(3)
                )
            })?;
        if info.array_started {
            return Err("the array is started: stop it first (Storage › Array)".into());
        }
        if let Some(what) = self.in_use(&card) {
            return Err(format!(
                "a disk behind the card is in use: {what}. Unmount it first"
            ));
        }
        {
            let mut update = self.update.lock().unwrap();
            if update.as_ref().is_some_and(|u| u.running) {
                return Err("a SAS card is being updated already".into());
            }
            *update = Some(Update {
                slot: slot.into(),
                step: "Starting".into(),
                running: true,
                ..Update::default()
            });
        }
        let me = self.clone();
        let (firmware, version) = (firmware.to_string(), version.clone());
        let bios = bios.map(str::to_string);
        std::thread::spawn(move || {
            let result =
                me.update_card(&kept, &card, &program, &firmware, bios.as_deref(), &version);
            eprintln!(
                "paritasd: SAS card {}: {}",
                card.slot,
                result.as_ref().unwrap_or_else(|e| e)
            );
            let _ = std::fs::remove_dir_all(me.host(WORK));
            let mut update = me.update.lock().unwrap();
            if let Some(u) = update.as_mut() {
                u.running = false;
                match result {
                    Ok(m) => u.done = Some(m),
                    Err(e) => u.error = Some(e),
                }
            }
        });
        Ok("the card is being updated: do not turn the server off".into())
    }

    /// Runs Broadcom's program, in a unit of its own, so that it goes on
    /// should this server end. What it printed, also if it failed.
    fn flash(&self, args: &[&str]) -> (bool, String) {
        let log = format!("{WORK}/log.txt");
        let _ = std::fs::remove_file(self.host(&log));
        let program = format!("{WORK}/program");
        let mut all = vec![
            "--what=shutdown:sleep",
            "--who=Paritas",
            "--why=A SAS card's firmware is being updated",
            "--mode=block",
            "systemd-run",
            "--wait",
            "--pipe",
            "--collect",
            "--quiet",
        ];
        let unit = format!("--unit={UNIT}");
        let writes = format!("--property=ReadWritePaths={WORK}");
        let there = format!("--property=WorkingDirectory={WORK}");
        all.extend([
            unit.as_str(),
            // It is not ours: what it does not need, it does not get.
            "--property=ProtectSystem=strict",
            writes.as_str(),
            there.as_str(),
            "--property=ProtectHome=yes",
            "--property=PrivateNetwork=yes",
            "--property=InaccessiblePaths=-/mnt -/boot -/etc/shadow -/etc/paritas",
            "--",
            program.as_str(),
            "-l",
            log.as_str(),
        ]);
        all.extend(args);
        let ran = self.programs.run("systemd-inhibit", &all);
        let printed = std::fs::read(self.host(&log))
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let ok = ran.is_ok();
        let said = match ran {
            Ok(out) if printed.trim().is_empty() => out,
            Err(e) if printed.trim().is_empty() => e,
            _ => printed,
        };
        let said: String = said
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect();
        let mut update = self.update.lock().unwrap();
        if let Some(u) = update.as_mut() {
            u.log += &format!("> {}\n{}\n\n", args.join(" "), said.trim());
        }
        (ok, said)
    }

    fn step(&self, step: &str) {
        if let Some(u) = self.update.lock().unwrap().as_mut() {
            u.step = step.into();
        }
    }

    fn update_card(
        &self,
        kept: &Path,
        card: &SasCard,
        program: &str,
        firmware: &str,
        bios: Option<&str>,
        version: &str,
    ) -> Result<String, String> {
        let work = self.host(WORK);
        let _ = std::fs::remove_dir_all(&work);
        let put = |from: &str, to: &str| {
            std::fs::create_dir_all(&work)
                .and_then(|()| std::fs::copy(kept.join(from), work.join(to)))
                .map(drop)
                .map_err(|e| format!("{from}: {e}"))
        };
        put(program, "program")?;
        put(firmware, "new.bin")?;
        if let Some(b) = bios {
            put(b, "new.rom")?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |at: &Path, m| std::fs::set_permissions(at, std::fs::Permissions::from_mode(m));
            mode(&work, 0o700)
                .and_then(|()| mode(&work.join("program"), 0o700))
                .map_err(|e| format!("{WORK}: {e}"))?;
        }

        self.step("Finding the card");
        let find = || {
            let (_, listed) = self.flash(&["-listall"]);
            number(&listed, &card.slot)
        };
        let (n, was) =
            find().ok_or("Broadcom's program does not find the card. Nothing was changed")?;
        let nothing = "Nothing was changed";

        self.step("Saving the firmware it has");
        let (_, listed) = self.flash(&["-c", &n, "-list"]);
        self.flash(&["-c", &n, "-ufirmware", "old.bin"]);
        let old = std::fs::read(work.join("old.bin")).unwrap_or_default();
        if !matches!(what_is(&old), Some(Ok(What::Firmware { .. }))) {
            return Err(format!(
                "the firmware it has could not be saved, so it was not updated. {nothing}"
            ));
        }
        // It may have none.
        self.flash(&["-c", &n, "-ubios", "old.rom"]);
        let to = kept.join(SAVED);
        let name = format!(
            "{}-{was}",
            if card.address.is_empty() {
                &card.chip
            } else {
                &card.address
            }
        );
        let name: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || ".-".contains(*c))
            .collect();
        let save = |ending: &str, bytes: &[u8]| {
            let at = to.join(format!("{name}{ending}"));
            std::fs::create_dir_all(&to)
                .and_then(|()| crate::record::save(&at, bytes))
                .map_err(|e| format!("the firmware it has could not be saved: {e}. {nothing}"))?;
            let _ = std::fs::remove_file(crate::record::tmp_of(&at));
            Ok::<(), String>(())
        };
        save(".bin", &old)?;
        if let Ok(rom) = std::fs::read(work.join("old.rom")) {
            save(".rom", &rom)?;
        }
        save(
            ".txt",
            format!(
                "Card: {}, chip {}\nPCI address: {}\nSAS address: {}\nAssembly: {}\nSerial number: \
                 {}\nFirmware: {was}\n\n{}\n",
                card.model, card.chip, card.slot, card.address, card.assembly, card.serial, listed
            )
            .as_bytes(),
        )?;

        self.step("Updating: do not turn the server off");
        // Silent: a check that fails ends it, instead of asking to go on.
        let mut args = vec!["-s", "-c", &n, "-f", "new.bin"];
        if bios.is_some() {
            args.extend(["-b", "new.rom"]);
        }
        let (ok, _) = self.flash(&args);

        self.step("Checking");
        let now = find().map(|(_, v)| v);
        match (ok, now) {
            (true, Some(v)) if v == version => Ok(format!(
                "the card has firmware {v} now (it had {was}, which is saved on the stick). \
                 Restart the server before you start the array"
            )),
            (_, Some(v)) if v == was && v != version => Err(format!(
                "the card was not updated: it still has firmware {was}. What Broadcom's program \
                 says is below"
            )),
            (_, Some(v)) => Err(format!(
                "the card has firmware {v}, and not all went well: see below what Broadcom's \
                 program says"
            )),
            (_, None) => Err(format!(
                "the card does not answer after the update. Do not turn the server off yet: see \
                 below what Broadcom's program says. Its firmware {was} is saved on the stick, in \
                 {}",
                to.display()
            )),
        }
    }
}

/// `sda1`'s `1`, and `nvme0n1p1`'s `p1`.
fn is_part(rest: &str) -> bool {
    let n = rest.strip_prefix('p').unwrap_or(rest);
    !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Firmware as Broadcom's is: a header, and a checksum that comes out.
    pub fn image(product: u16, version: [u8; 4]) -> Vec<u8> {
        let mut b = vec![7u8; 0x400];
        let mut put = |at: usize, n: u32| b[at..at + 4].copy_from_slice(&n.to_le_bytes());
        put(0x00, 0xEA00_0042);
        put(0x04, 0x5AFA_A55A);
        put(0x08, 0xA55A_FAA5);
        put(0x0C, 0x5AA5_5AFA);
        put(0x14, u32::from_be_bytes(version));
        put(0x20, (u32::from(product) << 16) | 0x1000);
        put(0x2C, 0x400);
        put(0x34, 0);
        let sum = b.chunks_exact(4).fold(0u32, |s, w| {
            s.wrapping_add(u32::from_le_bytes(w.try_into().unwrap()))
        });
        b[0x34..0x38].copy_from_slice(&0u32.wrapping_sub(sum).to_le_bytes());
        b
    }

    fn program(text: &str) -> Vec<u8> {
        let mut b = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x3e\0".to_vec();
        b.extend(text.as_bytes());
        b
    }

    fn rom() -> Vec<u8> {
        let mut b = vec![0u8; 0x200];
        b[..2].copy_from_slice(&[0x55, 0xAA]);
        b[0x18] = 0x40;
        b[0x40..0x46].copy_from_slice(b"PCIR\x00\x10");
        b
    }

    #[test]
    fn files_are_known_by_what_is_in_them() {
        let is = |b: &[u8]| what_is(b).unwrap().unwrap();
        let What::Firmware {
            mode,
            version,
            family,
            ..
        } = is(&image(0x2213, [20, 0, 7, 0]))
        else {
            panic!("not firmware");
        };
        assert_eq!(
            (mode.as_str(), version.as_str(), family),
            ("IT", "20.00.07.00", 0x13)
        );
        assert!(matches!(is(&image(0x2721, [16, 0, 12, 0])),
            What::Firmware { mode, family: 0x21, .. } if mode == "IR"));
        assert_eq!(
            is(&program("LSI Corporation SAS2Flash")),
            What::Program { generation: 2 }
        );
        assert_eq!(
            is(&program("sas2flash… SAS3FLASH")),
            What::Program { generation: 3 }
        );
        assert_eq!(is(&rom()), What::Bios);
        // Damaged, cut short, for another chip or processor.
        let why = |b: &[u8]| what_is(b).unwrap().unwrap_err();
        let mut bad = image(0x2213, [20, 0, 7, 0]);
        bad[0x200] ^= 1;
        assert!(why(&bad).contains("damaged"));
        assert!(why(&image(0x2213, [20, 0, 7, 0])[..0x300]).contains("cut short"));
        assert!(why(&image(0x2213, [20, 0, 7, 0])[..0x18]).contains("cut short"));
        assert!(why(&image(0x2231, [1, 0, 0, 0])).contains("not updated from here"));
        let mut arm = program("sas3flash");
        arm[18] = 0xB7;
        assert!(why(&arm).contains("another processor"));
        for other in [
            &b""[..],
            b"hello",
            b"\x7fELF",
            &[0x55, 0xAA],
            &program("ls"),
        ] {
            assert!(what_is(other).is_none());
        }
    }

    #[test]
    fn cards_and_their_numbers() {
        assert_eq!(
            (generation("SAS2308"), family("SAS2308")),
            (Some(2), Some(0x14))
        );
        assert_eq!(
            (generation("SAS3224"), family("SAS3224")),
            (Some(3), Some(0x28))
        );
        assert_eq!((generation("SAS3408"), family("SAS3408")), (None, None));
        assert_eq!(pci("0000:01:00.0"), Some([0, 1, 0, 0]));
        assert_eq!(pci("00:0a:00:00"), Some([0, 10, 0, 0]));
        for not in ["host4", "1:2:3", "0000:01:00.x", ""] {
            assert_eq!(pci(not), None, "{not}");
        }
        let listed = "\tAdapter Selected is a LSI SAS: SAS2008(B2)\n\n\
            Num   Ctlr            FW Ver        NVDATA        x86-BIOS         PCI Addr\n\
            ----------------------------------------------------------------------------\n\n\
            0  SAS2008(B2)     20.00.07.00    14.01.00.08    07.39.02.00     00:01:00:00\n\
            1  SAS2308_2(D1)   19.00.00.00    13.00.00.10      No Image      00:0a:00:00\n";
        let at = |slot| number(listed, slot);
        assert_eq!(at("0000:01:00.0"), Some(("0".into(), "20.00.07.00".into())));
        assert_eq!(at("0000:0a:00.0"), Some(("1".into(), "19.00.00.00".into())));
        assert_eq!(at("0000:02:00.0"), None);
        assert!(is_part("1") && is_part("p2") && !is_part("b") && !is_part(""));
    }

    #[cfg(unix)]
    struct Fake {
        root: PathBuf,
        ran: Mutex<Vec<String>>,
        /// The firmware the card has.
        has: Mutex<String>,
        /// Whether the program refuses.
        refuses: Mutex<bool>,
    }

    #[cfg(unix)]
    impl Programs for Arc<Fake> {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            assert_eq!(program, "systemd-inhibit");
            let at = args.iter().position(|a| *a == "--").unwrap();
            let args = &args[at + 4..];
            self.ran.lock().unwrap().push(args.join(" "));
            let work = self.host(Path::new(WORK));
            let mut said = String::new();
            let mut ok = true;
            if args.contains(&"-listall") {
                said = format!(
                    "0  SAS2008(B2)     {}    14.01.00.08    07.39.02.00     00:01:00:00\n",
                    self.has.lock().unwrap()
                );
            } else if args.contains(&"-ufirmware") {
                std::fs::write(work.join("old.bin"), image(0x2213, [19, 0, 0, 0])).unwrap();
            } else if args.contains(&"-f") {
                ok = !*self.refuses.lock().unwrap();
                if ok {
                    *self.has.lock().unwrap() = "20.00.07.00".into();
                } else {
                    said = "ERROR: Cannot Flash IT Firmware over IR Firmware!".into();
                }
            }
            std::fs::write(work.join("log.txt"), said).unwrap();
            if ok {
                Ok(String::new())
            } else {
                Err("exit status: 1".into())
            }
        }
        fn write(&self, _: &Path, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn host(&self, path: &Path) -> PathBuf {
            self.root.join(path.strip_prefix("/").unwrap_or(path))
        }
        fn mounted(&self, _: &Path) -> bool {
            true
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
    }

    // Links and paths are the system's.
    #[cfg(unix)]
    #[test]
    fn a_card_is_updated() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("paritas-sas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = |at: &str, text: &[u8]| {
            let at = root.join(at);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        };
        let card = "sys/devices/pci0000:00/0000:00:01.0/0000:01:00.0/host4";
        for (name, text) in [
            ("version_product", "LSISAS2008\n"),
            ("version_fw", "19.00.00.00\n"),
            ("version_bios", "00.00.00.00\n"),
            ("board_name", "SAS9211-8i\n"),
            ("board_assembly", "H3-25250-02B\n"),
            ("board_tracer", "SP12345678\n"),
            ("host_sas_address", "0x500605b001234567\n"),
        ] {
            file(&format!("{card}/scsi_host/host4/{name}"), text.as_bytes());
        }
        file(&format!("{card}/target/block/sdb/size"), b"1");
        file(
            "sys/devices/pci0000:00/0000:00:17.0/ata1/host0/scsi_host/host0/proc_name",
            b"ahci",
        );
        for d in ["sys/class/scsi_host", "sys/block"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let link = |to: &str, at: &str| symlink(root.join(to), root.join(at)).unwrap();
        link(
            &format!("{card}/scsi_host/host4"),
            "sys/class/scsi_host/host4",
        );
        link(
            "sys/devices/pci0000:00/0000:00:17.0/ata1/host0/scsi_host/host0",
            "sys/class/scsi_host/host0",
        );
        link(&format!("{card}/target/block/sdb"), "sys/block/sdb");
        file("sys/block/ublkb0/size", b"1");
        file("proc/1/mounts", b"/dev/sdb1 /mnt/usb xfs rw 0 0\n");

        let fake = Arc::new(Fake {
            root: root.clone(),
            ran: Mutex::default(),
            has: Mutex::new("19.00.00.00".into()),
            refuses: Mutex::new(true),
        });
        let kept = root.join("boot/sas");
        let sas = Sas::with_programs(Some(kept.clone()), Arc::new(Arc::clone(&fake)));
        let info = sas.info();
        assert_eq!(info.cards.len(), 1);
        let c = &info.cards[0];
        assert_eq!(
            (c.model.as_str(), c.chip.as_str()),
            ("SAS9211-8i", "SAS2008")
        );
        assert_eq!((c.slot.as_str(), c.generation), ("0000:01:00.0", Some(2)));
        assert_eq!((c.address.as_str(), &c.bios), ("500605b001234567", &None));
        assert_eq!(c.disks, ["sdb"]);
        assert!(info.array_started);

        // Its files, from a share.
        let share = "mnt/user/media/sas";
        file(&format!("{share}/sas2flash"), &program("SAS2Flash"));
        file(
            &format!("{share}/2118it.bin"),
            &image(0x2213, [20, 0, 7, 0]),
        );
        file(
            &format!("{share}/3008it.bin"),
            &image(0x2221, [16, 0, 12, 0]),
        );
        file(&format!("{share}/readme.txt"), b"read me");
        file("mnt/user/media/none/readme.txt", b"read me");
        file("etc/2118it.bin", &image(0x2213, [20, 0, 7, 0]));
        symlink(root.join("etc"), root.join("mnt/user/media/link")).unwrap();
        for bad in [
            "/etc",
            "/mnt/user/media/link",
            "/mnt/user/media/none",
            "/mnt/user/no",
        ] {
            assert!(sas.take(bad).is_err(), "{bad}");
        }
        let took = sas.take("/mnt/user/media/sas/").unwrap();
        assert_eq!(took, "taken: 2118it.bin, 3008it.bin, sas2flash");
        assert_eq!(sas.info().files.len(), 3);
        assert_eq!(std::fs::read_dir(&kept).unwrap().count(), 3);

        // Not with the array started, a disk of it in use, or another's file.
        let slot = "0000:01:00.0";
        let refused = |f: &str| sas.start_update(slot, f, None).unwrap_err();
        assert!(refused("3008it.bin").contains("this one has a SAS2008"));
        assert!(refused("sas2flash").contains("not firmware"));
        assert!(refused("2118it.bin").contains("array is started"));
        std::fs::remove_dir_all(root.join("sys/block/ublkb0")).unwrap();
        assert!(refused("2118it.bin").contains("sdb1"));
        file("proc/1/mounts", b"/dev/sdba1 /mnt/x xfs rw 0 0\n");
        assert!(
            sas.start_update("0000:09:00.0", "2118it.bin", None)
                .is_err()
        );

        let wait = || {
            while sas.busy() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            sas.info().update.unwrap()
        };
        // The program refuses: said, with its words, and nothing changed.
        sas.start_update(slot, "2118it.bin", None).unwrap();
        let u = wait();
        assert!(u.error.unwrap().contains("still has firmware 19.00.00.00"));
        assert!(u.log.contains("IT Firmware over IR"));
        assert!(!root.join("run/paritas/sas").exists());

        *fake.refuses.lock().unwrap() = false;
        sas.start_update(slot, "2118it.bin", None).unwrap();
        let u = wait();
        assert!(u.done.unwrap().contains("20.00.07.00 now"), "{:?}", u.error);
        // Never with the switch that overrides its checks, nor an erase.
        let ran = fake.ran.lock().unwrap().clone();
        assert!(ran.contains(&"-s -c 0 -f new.bin".to_string()), "{ran:?}");
        assert!(!ran.iter().any(|r| r.contains("-o") || r.contains("-e ")));
        let saved = sas.info().saved;
        assert_eq!(
            saved,
            [
                "500605b001234567-19.00.00.00.bin",
                "500605b001234567-19.00.00.00.txt"
            ]
        );
        sas.remove("3008it.bin").unwrap();
        assert!(sas.remove("3008it.bin").is_err());
        assert!(sas.remove("saved").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
