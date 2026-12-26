//! Disk health: SMART data and temperatures, read with `smartctl`
//! (smartmontools) and judged against limits.
//!
//! `smartctl -j -a -n standby` is used, so a disk that has spun down is
//! not woken: it is reported as in standby, keeping its last reading. Disks
//! behind USB bridges smartctl does not recognise are tried again as SATA
//! behind a SAT bridge (`-d sat`), which most USB enclosures are. A disk
//! without SMART (a virtual disk, a USB flash drive, a bridge that hides
//! it) is reported as unavailable, which is not a fault.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How healthy a disk looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    /// No SMART data could be read.
    #[default]
    Unavailable,
    /// Spun down: not read, so as not to wake it.
    Standby,
    /// Nothing wrong found.
    Ok,
    /// Worth watching: sectors reallocated or pending, cable errors, warm.
    Warning,
    /// Failing or about to: SMART says so, unreadable sectors, too hot.
    Failing,
}

impl HealthState {
    /// Its name, as shown.
    pub fn name(self) -> &'static str {
        match self {
            HealthState::Unavailable => "unavailable",
            HealthState::Standby => "standby",
            HealthState::Ok => "ok",
            HealthState::Warning => "warning",
            HealthState::Failing => "failing",
        }
    }
}

/// Temperature limits, in °C.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Hard disks: warning at or above.
    pub hdd_warn: i64,
    /// Hard disks: critical at or above.
    pub hdd_crit: i64,
    /// SSDs and NVMe: warning at or above.
    pub ssd_warn: i64,
    /// SSDs and NVMe: critical at or above.
    pub ssd_crit: i64,
}

impl Default for Limits {
    fn default() -> Limits {
        // Unraid's defaults for hard disks; SSDs run warmer.
        Limits {
            hdd_warn: 45,
            hdd_crit: 55,
            ssd_warn: 60,
            ssd_crit: 70,
        }
    }
}

/// A disk's health, as last read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskHealth {
    /// The overall judgement.
    pub state: HealthState,
    /// What is wrong, worst first, for people.
    #[serde(default)]
    pub problems: Vec<String>,
    /// Why there is no data (state unavailable), or other notes.
    #[serde(default)]
    pub note: Option<String>,
    /// When it was read, in seconds since 1970.
    #[serde(default)]
    pub checked_at: u64,
    /// The disk's model.
    #[serde(default)]
    pub model: Option<String>,
    /// Its serial number.
    #[serde(default)]
    pub serial: Option<String>,
    /// Whether it spins (`false` for SSDs and NVMe), if known.
    #[serde(default)]
    pub rotational: Option<bool>,
    /// SMART's own verdict: `false` if the disk says it is failing.
    #[serde(default)]
    pub smart_passed: Option<bool>,
    /// Temperature in °C.
    #[serde(default)]
    pub temperature: Option<i64>,
    /// Hours powered on.
    #[serde(default)]
    pub power_on_hours: Option<u64>,
    /// Sectors reallocated (ATA 5; SCSI grown defects).
    #[serde(default)]
    pub reallocated: Option<u64>,
    /// Sectors waiting to be reallocated (ATA 197).
    #[serde(default)]
    pub pending: Option<u64>,
    /// Sectors that could not be read offline (ATA 198).
    #[serde(default)]
    pub uncorrectable: Option<u64>,
    /// Errors on the link to the disk, usually a cable (ATA 199).
    #[serde(default)]
    pub crc_errors: Option<u64>,
    /// NVMe media and data integrity errors.
    #[serde(default)]
    pub media_errors: Option<u64>,
    /// NVMe: percentage of its rated endurance used.
    #[serde(default)]
    pub percentage_used: Option<u64>,
    /// Every SMART attribute the disk reports, as read: for the disk's
    /// page. Left out of the array's status, which every page polls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<SmartAttribute>,
    /// Problems the administrator acknowledged, which no longer warn while
    /// their count stays the same (see [`Acknowledged`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acknowledged: Vec<String>,
}

/// One SMART attribute. ATA disks report normalised values (higher is
/// better, worst seen, and the threshold at or below which it fails)
/// besides the raw one; NVMe disks report raw values only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartAttribute {
    /// The ATA attribute number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// Its name, such as `Reallocated_Sector_Ct`.
    pub name: String,
    /// The normalised value: higher is better.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u64>,
    /// The lowest normalised value seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worst: Option<u64>,
    /// At or below it, the attribute has failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<u64>,
    /// The raw value, as smartctl writes it.
    pub raw: String,
    /// When it failed, if it has (`now` or `past`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

/// The attributes in smartctl's JSON answer: the ATA table, or NVMe's
/// health log.
pub fn attributes(json: &Value) -> Vec<SmartAttribute> {
    if let Some(table) = json["ata_smart_attributes"]["table"].as_array() {
        return table
            .iter()
            .map(|a| SmartAttribute {
                id: a["id"].as_u64(),
                name: a["name"].as_str().unwrap_or("?").to_owned(),
                value: a["value"].as_u64(),
                worst: a["worst"].as_u64(),
                threshold: a["thresh"].as_u64(),
                raw: a["raw"]["string"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| a["raw"]["value"].as_u64().map(|v| v.to_string()))
                    .unwrap_or_default(),
                failed: a["when_failed"]
                    .as_str()
                    .filter(|w| !w.is_empty() && *w != "-")
                    .map(|w| if w == "In_the_past" { "past" } else { "now" }.to_owned()),
            })
            .collect();
    }
    let Some(log) = json["nvme_smart_health_information_log"].as_object() else {
        return Vec::new();
    };
    log.iter()
        .filter_map(|(key, v)| {
            let raw = match v {
                Value::Number(n) => n.to_string(),
                Value::Array(a) => a
                    .iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => return None,
            };
            let mut name = key.replace('_', " ");
            if let Some(f) = name.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            Some(SmartAttribute {
                name,
                raw,
                ..SmartAttribute::default()
            })
        })
        .collect()
}

impl DiskHealth {
    /// A short summary, such as `ok, 34 °C` or `warning: 8 pending sectors`.
    pub fn summary(&self) -> String {
        let mut s = self.state.name().to_owned();
        if let Some(t) = self.temperature {
            if self.state != HealthState::Standby {
                s.push_str(&format!(", {t} °C"));
            }
        }
        if let Some(p) = self.problems.first() {
            s.push_str(&format!(": {p}"));
            if self.problems.len() > 1 {
                s.push_str(&format!(" (+{} more)", self.problems.len() - 1));
            }
        } else if let Some(n) = &self.note {
            if self.state == HealthState::Unavailable {
                s.push_str(&format!(" ({n})"));
            }
        }
        s
    }
}

fn u(v: &Value) -> Option<u64> {
    v.as_u64()
}

fn messages(json: &Value) -> Vec<String> {
    json["smartctl"]["messages"]
        .as_array()
        .map(|m| {
            m.iter()
                .filter_map(|m| m["string"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Whether smartctl's answer says the disk is spun down.
pub fn in_standby(json: &Value) -> bool {
    messages(json).iter().any(|m| {
        let m = m.to_ascii_uppercase();
        m.contains("STANDBY") || m.contains("SLEEP MODE")
    })
}

/// Whether smartctl did not recognise a USB bridge (worth retrying as
/// `-d sat`).
pub fn unknown_usb_bridge(json: &Value) -> bool {
    messages(json)
        .iter()
        .any(|m| m.contains("Unknown USB bridge"))
}

/// The types smartctl may be told for a USB bridge it does not recognise,
/// besides `sat`, by its maker (the USB vendor ID). They use commands of the
/// maker's own, which another's chip may take for something else, so they
/// are tried with that maker's only.
pub fn bridge_types(vendor: &str) -> &'static [&'static str] {
    match vendor {
        // JMicron: NVMe enclosures, then old ones for IDE and SATA.
        "152d" => &["sntjmicron", "usbjmicron"],
        // ASMedia and Realtek: NVMe enclosures.
        "174c" => &["sntasmedia"],
        "0bda" => &["sntrealtek"],
        // Old enclosures.
        "04b4" => &["usbcypress"],
        "04fc" => &["usbsunplus"],
        "067b" => &["usbprolific"],
        _ => &[],
    }
}

/// Whether smartctl's answer has something of the disk's own health in it.
pub fn answers(json: &Value) -> bool {
    json["smart_status"]["passed"].is_boolean()
        || json["nvme_smart_health_information_log"].is_object()
        || json["ata_smart_attributes"]["table"].is_array()
}

/// Whether smartctl's I/O report (`-r ioctl`) shows the ATA pass-through
/// itself was refused: then the device does not speak ATA through its USB
/// bridge, and smartctl's "SLEEP mode" is the empty reply misread.
pub fn passthrough_refused(report: &str) -> bool {
    report.contains("unsupported scsi opcode")
        || report
            .lines()
            .any(|l| l.contains("CHECK POWER MODE returned -1"))
}

/// Judges smartctl's JSON answer (`smartctl -j -a`).
pub fn assess(json: &Value, limits: &Limits) -> DiskHealth {
    let mut h = DiskHealth {
        model: json["model_name"]
            .as_str()
            .or(json["scsi_model_name"].as_str())
            .map(str::to_owned),
        serial: json["serial_number"].as_str().map(str::to_owned),
        ..DiskHealth::default()
    };
    if in_standby(json) {
        h.state = HealthState::Standby;
        h.note = Some("spun down; not woken to read it".into());
        return h;
    }
    let nvme = &json["nvme_smart_health_information_log"];
    let is_nvme = nvme.is_object();
    h.rotational = match json["rotation_rate"].as_u64() {
        Some(0) => Some(false),
        Some(_) => Some(true),
        None if is_nvme => Some(false),
        None => None,
    };
    h.smart_passed = json["smart_status"]["passed"].as_bool();
    h.attributes = attributes(json);
    h.temperature = json["temperature"]["current"]
        .as_i64()
        .or(nvme["temperature"].as_i64());
    h.power_on_hours = u(&json["power_on_time"]["hours"]);
    let raw = |id: u64| -> Option<u64> {
        json["ata_smart_attributes"]["table"]
            .as_array()?
            .iter()
            .find(|a| a["id"].as_u64() == Some(id))
            .and_then(|a| a["raw"]["value"].as_u64())
    };
    h.reallocated = raw(5).or(u(&json["scsi_grown_defect_list"]));
    h.pending = raw(197);
    h.uncorrectable = raw(198);
    h.crc_errors = raw(199);
    if is_nvme {
        h.media_errors = u(&nvme["media_errors"]);
        h.percentage_used = u(&nvme["percentage_used"]);
    }
    let has_data =
        h.smart_passed.is_some() || h.temperature.is_some() || h.reallocated.is_some() || is_nvme;
    if !has_data {
        h.state = HealthState::Unavailable;
        h.note = Some(
            messages(json)
                .into_iter()
                .next()
                .unwrap_or_else(|| "the disk reports no SMART data".into()),
        );
        return h;
    }

    let mut failing = Vec::new();
    let mut warnings = Vec::new();
    if h.smart_passed == Some(false) {
        failing.push("SMART reports the disk is failing".to_owned());
    }
    let exit = json["smartctl"]["exit_status"].as_u64().unwrap_or(0);
    if exit & 0x10 != 0 && h.smart_passed != Some(false) {
        failing.push("a pre-failure attribute is below its threshold".into());
    }
    let count = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    if let Some(n) = h.pending.filter(|&n| n > 0) {
        warnings.push(pending_text(n));
    }
    if let Some(n) = h.uncorrectable.filter(|&n| n > 0) {
        failing.push(count(n, "uncorrectable sector", "uncorrectable sectors"));
    }
    if let Some(n) = h.reallocated.filter(|&n| n > 0) {
        warnings.push(reallocated_text(n));
    }
    if let Some(n) = h.crc_errors.filter(|&n| n > 0) {
        warnings.push(crc_text(n));
    }
    if let Some(n) = h.media_errors.filter(|&n| n > 0) {
        failing.push(count(n, "media error", "media errors"));
    }
    if nvme["critical_warning"].as_u64().is_some_and(|w| w != 0) {
        failing.push("the NVMe drive raised a critical warning".into());
    }
    if let Some(p) = h.percentage_used.filter(|&p| p >= 90) {
        warnings.push(format!("{p}% of its rated endurance used"));
    }
    if let Some(t) = h.temperature {
        let (warn, crit) = if h.rotational == Some(false) {
            (limits.ssd_warn, limits.ssd_crit)
        } else {
            (limits.hdd_warn, limits.hdd_crit)
        };
        if t >= crit {
            failing.push(format!("{t} °C: too hot (limit {crit} °C)"));
        } else if t >= warn {
            warnings.push(format!("{t} °C: warm (warning at {warn} °C)"));
        }
    }
    h.state = if !failing.is_empty() {
        HealthState::Failing
    } else if !warnings.is_empty() {
        HealthState::Warning
    } else {
        HealthState::Ok
    };
    h.problems = failing.into_iter().chain(warnings).collect();
    h
}

fn plural_count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn pending_text(n: u64) -> String {
    plural_count(
        n,
        "sector pending reallocation",
        "sectors pending reallocation",
    )
}

fn reallocated_text(n: u64) -> String {
    plural_count(n, "reallocated sector", "reallocated sectors")
}

fn crc_text(n: u64) -> String {
    format!(
        "{} (check the cable or USB link)",
        plural_count(n, "link CRC error", "link CRC errors")
    )
}

// --- Acknowledged counts ---

impl DiskHealth {
    /// Puts back the problems an acknowledgement had set aside.
    pub fn unacknowledge(&mut self) {
        if self.acknowledged.is_empty() {
            return;
        }
        self.problems.append(&mut self.acknowledged);
        if self.state == HealthState::Ok {
            self.state = HealthState::Warning;
        }
    }
}

/// Counts the administrator has seen and accepted for one disk: a reading
/// whose counts are no higher warns no more about them, so that a disk
/// with a few long-standing reallocated sectors does not keep the banner
/// and bell lit. A count that grows warns (and notifies) again. Only
/// counts that warn can be acknowledged; those that mean failing cannot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acknowledged {
    /// Reallocated sectors.
    #[serde(default)]
    pub reallocated: u64,
    /// Sectors pending reallocation.
    #[serde(default)]
    pub pending: u64,
    /// Link CRC errors.
    #[serde(default)]
    pub crc_errors: u64,
}

impl Acknowledged {
    /// The counts of `h` that can be acknowledged; `None` if it has none.
    pub fn of(h: &DiskHealth) -> Option<Acknowledged> {
        let a = Acknowledged {
            reallocated: h.reallocated.unwrap_or(0),
            pending: h.pending.unwrap_or(0),
            crc_errors: h.crc_errors.unwrap_or(0),
        };
        (a != Acknowledged::default()).then_some(a)
    }

    /// Moves the problems of `h` that this covers to its acknowledged
    /// list, and judges it again without them.
    pub fn apply(&self, h: &mut DiskHealth) {
        // In the order the problems are listed.
        let covered = [
            (h.pending, self.pending, pending_text as fn(u64) -> String),
            (h.reallocated, self.reallocated, reallocated_text),
            (h.crc_errors, self.crc_errors, crc_text),
        ];
        for (now, seen, text) in covered {
            let Some(n) = now.filter(|&n| n > 0 && n <= seen) else {
                continue;
            };
            let problem = text(n);
            if let Some(i) = h.problems.iter().position(|p| *p == problem) {
                h.problems.remove(i);
                h.acknowledged.push(problem);
            }
        }
        if h.state == HealthState::Warning && h.problems.is_empty() {
            h.state = HealthState::Ok;
        }
    }
}

/// Each disk's acknowledged counts, by serial number (so they follow the
/// disk, as its history does), kept in a file.
#[derive(Debug, Default)]
pub struct Acknowledgements {
    file: Option<std::path::PathBuf>,
    acks: std::sync::Mutex<std::collections::BTreeMap<String, Acknowledged>>,
}

impl Acknowledgements {
    /// Kept in `file` (read now if it exists), or nowhere if `None`.
    pub fn new(file: Option<std::path::PathBuf>) -> Acknowledgements {
        let acks = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        Acknowledgements {
            file,
            acks: std::sync::Mutex::new(acks),
        }
    }

    /// Applies the acknowledgement of `h`'s disk, if there is one.
    pub fn apply(&self, h: &mut DiskHealth) {
        let Some(serial) = &h.serial else { return };
        if let Some(a) = self.acks.lock().unwrap().get(serial).cloned() {
            a.apply(h);
        }
    }

    /// Acknowledges the counts of `h` (as read, before any acknowledgement),
    /// or forgets its disk's acknowledgement if `ack` is `None`.
    pub fn set(&self, serial: &str, ack: Option<Acknowledged>) -> Result<(), String> {
        let mut acks = self.acks.lock().unwrap();
        let mut new = acks.clone();
        match ack {
            Some(a) => new.insert(serial.to_owned(), a),
            None => new.remove(serial),
        };
        if let Some(file) = &self.file {
            let bytes = serde_json::to_vec_pretty(&new).map_err(|e| e.to_string())?;
            crate::record::save(file, &bytes)
                .map_err(|e| format!("cannot keep the acknowledged health counts: {e}"))?;
        }
        *acks = new;
        Ok(())
    }
}

// --- History ---

/// Where each disk's health history is kept: a file per disk.
pub const DEFAULT_HISTORY_DIR: &str = "/var/lib/paritas/health";

/// How long a disk's history goes without a record while nothing changes.
const RECORD_EVERY: u64 = 24 * 3600;

/// How many records a disk's history keeps; trimmed to three quarters of
/// this when reached.
const HISTORY_RECORDS: usize = 2000;

/// One reading in a disk's history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthRecord {
    /// When it was read, in seconds since 1970.
    pub time: u64,
    /// The judgement.
    pub state: HealthState,
    /// Temperature in °C.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<i64>,
    /// Hours powered on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_on_hours: Option<u64>,
    /// Sectors reallocated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reallocated: Option<u64>,
    /// Sectors pending reallocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<u64>,
    /// Uncorrectable sectors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncorrectable: Option<u64>,
    /// Link CRC errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crc_errors: Option<u64>,
    /// NVMe media errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_errors: Option<u64>,
    /// NVMe endurance used, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percentage_used: Option<u64>,
    /// What was wrong.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

impl HealthRecord {
    /// The record of a reading.
    pub fn of(h: &DiskHealth) -> HealthRecord {
        HealthRecord {
            time: h.checked_at,
            state: h.state,
            temperature: h.temperature,
            power_on_hours: h.power_on_hours,
            reallocated: h.reallocated,
            pending: h.pending,
            uncorrectable: h.uncorrectable,
            crc_errors: h.crc_errors,
            media_errors: h.media_errors,
            percentage_used: h.percentage_used,
            problems: h.problems.clone(),
        }
    }

    /// Whether `other` says something new: another judgement, or a count
    /// that moved. Temperature and hours alone do not count.
    fn differs(&self, other: &HealthRecord) -> bool {
        self.state != other.state
            || self.reallocated != other.reallocated
            || self.pending != other.pending
            || self.uncorrectable != other.uncorrectable
            || self.crc_errors != other.crc_errors
            || self.media_errors != other.media_errors
            || self.percentage_used != other.percentage_used
    }
}

/// The name a disk's history is kept under: its model and serial number,
/// so that it follows the disk, not its place in the array.
pub fn history_key(h: &DiskHealth) -> Option<String> {
    let serial = h.serial.as_deref()?.trim();
    if serial.is_empty() {
        return None;
    }
    let model = h.model.as_deref().unwrap_or("disk").trim();
    let key: String = format!("{model}_{serial}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(key.trim_start_matches('.').to_owned())
}

/// Each disk's health history, kept in a directory: a record is added when
/// the judgement or a count changes, and otherwise once a day, so that the
/// stick it is kept on is not worn by every reading.
#[derive(Debug)]
pub struct HealthLog {
    dir: Option<std::path::PathBuf>,
    last: std::sync::Mutex<std::collections::BTreeMap<String, HealthRecord>>,
    /// The temperatures of the last days, with their times: in memory only,
    /// as so many would wear the stick.
    warmth: std::sync::Mutex<std::collections::BTreeMap<String, Vec<(u64, i64)>>>,
}

/// How long temperatures are kept in memory, and how close together.
const WARMTH_FOR: u64 = 3 * 24 * 3600;
const WARMTH_EVERY: u64 = 10 * 60;

impl HealthLog {
    /// A history kept in `dir`; kept nowhere if `None`.
    pub fn new(dir: Option<std::path::PathBuf>) -> HealthLog {
        HealthLog {
            dir,
            last: Default::default(),
            warmth: Default::default(),
        }
    }

    fn file(&self, key: &str) -> Option<std::path::PathBuf> {
        Some(self.dir.as_ref()?.join(format!("{key}.jsonl")))
    }

    /// Adds `h` to its disk's history if it says something new, or if the
    /// last record is a day old. Readings without data (spun down,
    /// unavailable) are not kept. Returns whether it was added.
    pub fn record(&self, h: &DiskHealth) -> Result<bool, String> {
        if matches!(h.state, HealthState::Standby | HealthState::Unavailable) {
            return Ok(false);
        }
        self.keep_warmth(h);
        let Some((key, file)) = history_key(h).and_then(|k| Some((k.clone(), self.file(&k)?)))
        else {
            return Ok(false);
        };
        let new = HealthRecord::of(h);
        let mut last = self.last.lock().unwrap();
        if !last.contains_key(&key) {
            if let Some(old) = read_records(&file).pop() {
                last.insert(key.clone(), old);
            }
        }
        if let Some(old) = last.get(&key) {
            if !old.differs(&new) && new.time < old.time + RECORD_EVERY {
                return Ok(false);
            }
        }
        append_record(&file, &new)?;
        last.insert(key, new);
        Ok(true)
    }

    fn keep_warmth(&self, h: &DiskHealth) {
        let (Some(key), Some(degrees)) = (history_key(h), h.temperature) else {
            return;
        };
        let mut warmth = self.warmth.lock().unwrap();
        let of_it = warmth.entry(key).or_default();
        // A clock put back begins anew.
        of_it.retain(|(t, _)| *t <= h.checked_at && t + WARMTH_FOR >= h.checked_at);
        if of_it
            .last()
            .is_none_or(|(t, _)| h.checked_at >= t + WARMTH_EVERY)
        {
            of_it.push((h.checked_at, degrees));
        }
    }

    /// The temperatures of the disk read as `h` in the last three days, or
    /// since the server started, with their times, oldest first.
    pub fn warmth(&self, h: &DiskHealth) -> Vec<(u64, i64)> {
        let warmth = self.warmth.lock().unwrap();
        let of_it = history_key(h).and_then(|k| warmth.get(&k).cloned());
        of_it.unwrap_or_default()
    }

    /// The history of the disk read as `h`, oldest first.
    pub fn read(&self, h: &DiskHealth) -> Vec<HealthRecord> {
        history_key(h)
            .and_then(|k| self.file(&k))
            .map(|f| read_records(&f))
            .unwrap_or_default()
    }
}

fn read_records(file: &std::path::Path) -> Vec<HealthRecord> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn append_record(file: &std::path::Path, record: &HealthRecord) -> Result<(), String> {
    append_capped(file, record, HISTORY_RECORDS)
}

fn append_capped(file: &std::path::Path, record: &HealthRecord, cap: usize) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("{}: {e}", file.display());
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let lines = std::fs::read(file).map_or(0, |b| b.iter().filter(|&&c| c == b'\n').count());
    if lines + 1 >= cap {
        let mut records = read_records(file);
        // Rewrite, keeping the newest.
        records.drain(..(records.len() + 1).saturating_sub(cap * 3 / 4));
        records.push(record.clone());
        let mut text = String::new();
        for r in &records {
            text.push_str(&serde_json::to_string(r).expect("serialises"));
            text.push('\n');
        }
        crate::record::save(file, text.as_bytes()).map_err(fail)?;
        // The file is added to from here on: its copy would be an old one.
        let _ = std::fs::remove_file(crate::record::tmp_of(file));
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .map_err(fail)?;
    let mut line = serde_json::to_string(record).expect("serialises");
    line.push('\n');
    f.write_all(line.as_bytes()).map_err(fail)
}

// --- Self-tests ---

/// A SMART self-test to start, or stopping the one running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelfTest {
    /// A short test: a few minutes.
    Short,
    /// An extended (long) test: reads the whole surface; hours.
    Long,
    /// Stop the test running.
    Abort,
}

impl SelfTest {
    /// Its name, as shown.
    pub fn name(self) -> &'static str {
        match self {
            SelfTest::Short => "short",
            SelfTest::Long => "extended",
            SelfTest::Abort => "abort",
        }
    }
}

/// A finished self-test, from the disk's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfTestEntry {
    /// What test it was, as the disk says (`Short offline`, …).
    pub kind: String,
    /// How it ended, as the disk says.
    pub status: String,
    /// Whether it passed; `None` if it was stopped or did not finish.
    pub passed: Option<bool>,
    /// The disk's age when it ran, in power-on hours.
    pub hours: Option<u64>,
    /// The first sector that failed, if one did.
    #[serde(default)]
    pub lba: Option<u64>,
}

/// A disk's self-tests: the one running, and its log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfTests {
    /// Whether the disk can run self-tests.
    pub supported: bool,
    /// How much of the running test is left, in percent; `None` if none
    /// runs.
    pub running: Option<u64>,
    /// About how long a short and an extended test take, in minutes.
    #[serde(default)]
    pub minutes: Option<(u64, u64)>,
    /// Finished tests, newest first.
    pub log: Vec<SelfTestEntry>,
    /// Why nothing is known, or other notes.
    #[serde(default)]
    pub note: Option<String>,
}

/// Reads smartctl's JSON answer to `-c -l selftest`.
pub fn parse_self_tests(json: &Value) -> SelfTests {
    let mut t = SelfTests::default();
    let ata = &json["ata_smart_data"];
    let nvme = &json["nvme_self_test_log"];
    if ata.is_object() {
        t.supported = ata["capabilities"]["self_tests_supported"]
            .as_bool()
            .unwrap_or(true);
        let status = &ata["self_test"]["status"];
        if status["value"].as_u64().is_some_and(|v| v >> 4 == 0xF) {
            t.running = Some(status["remaining_percent"].as_u64().unwrap_or(100));
        }
        let minutes = &ata["self_test"]["polling_minutes"];
        if let (Some(s), Some(l)) = (minutes["short"].as_u64(), minutes["extended"].as_u64()) {
            t.minutes = Some((s, l));
        }
        t.log = json["ata_smart_self_test_log"]["standard"]["table"]
            .as_array()
            .map(|table| {
                table
                    .iter()
                    .map(|e| SelfTestEntry {
                        kind: e["type"]["string"].as_str().unwrap_or("?").to_owned(),
                        status: e["status"]["string"].as_str().unwrap_or("?").to_owned(),
                        passed: e["status"]["passed"].as_bool(),
                        hours: e["lifetime_hours"].as_u64(),
                        lba: e["lba"].as_u64(),
                    })
                    .collect()
            })
            .unwrap_or_default();
    } else if nvme.is_object() {
        t.supported = true;
        if nvme["current_self_test_operation"]["value"]
            .as_u64()
            .is_some_and(|v| v != 0)
        {
            let done = nvme["current_self_test_completion_percent"]
                .as_u64()
                .unwrap_or(0);
            t.running = Some(100u64.saturating_sub(done));
        }
        t.log = nvme["table"]
            .as_array()
            .map(|table| {
                table
                    .iter()
                    .map(|e| {
                        let result = e["self_test_result"]["value"].as_u64();
                        SelfTestEntry {
                            kind: e["self_test_code"]["string"]
                                .as_str()
                                .unwrap_or("?")
                                .to_owned(),
                            status: e["self_test_result"]["string"]
                                .as_str()
                                .unwrap_or("?")
                                .to_owned(),
                            // 0: no error; 1, 2: aborted; others: failed.
                            passed: match result {
                                Some(0) => Some(true),
                                Some(1 | 2) | None => None,
                                Some(_) => Some(false),
                            },
                            hours: e["power_on_hours"].as_u64(),
                            lba: e["lba"].as_u64(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
    } else {
        t.note = Some(
            messages(json)
                .into_iter()
                .next()
                .unwrap_or_else(|| "this disk does not report self-tests".into()),
        );
    }
    t
}

/// Whether smartctl's answer says its command failed (bits 0 to 2 of its
/// exit status: bad arguments, the device could not be opened, a SMART
/// command failed).
pub fn command_failed(json: &Value) -> Option<String> {
    let exit = json["smartctl"]["exit_status"].as_u64().unwrap_or(0);
    (exit & 0x7 != 0).then(|| {
        messages(json)
            .into_iter()
            .next()
            .unwrap_or_else(|| format!("smartctl failed (status {exit})"))
    })
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::path::Path;
    use std::process::{Command, Stdio};

    fn smartctl(disk: &Path, args: &[&str], kind: Option<&str>) -> Result<Value, String> {
        let mut cmd = Command::new("smartctl");
        cmd.arg("-j").args(args);
        if let Some(kind) = kind {
            cmd.args(["-d", kind]);
        }
        let out = cmd
            .arg(disk)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    "smartctl is not installed (apt install smartmontools)".to_owned()
                }
                _ => format!("cannot run smartctl: {e}"),
            })?;
        // Its exit status is a bit mask of findings, not success: judge
        // the JSON instead.
        serde_json::from_slice(&out.stdout).map_err(|e| format!("smartctl's answer: {e}"))
    }

    /// Whether `disk` refuses ATA pass-through as SATA (see
    /// [`passthrough_refused`]). Sends only the power-mode query.
    fn sat_refused(disk: &Path) -> bool {
        Command::new("smartctl")
            .args(["-d", "sat", "-n", "standby", "-r", "ioctl,1", "-i"])
            .arg(disk)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|out| passthrough_refused(&String::from_utf8_lossy(&out.stdout)))
    }

    /// The USB vendor and product IDs of what `disk` is attached by.
    fn usb_ids(disk: &Path) -> Option<(String, String)> {
        let name = std::fs::canonicalize(disk).ok()?;
        let at = Path::new("/sys/class/block").join(name.file_name()?);
        let at = std::fs::canonicalize(at).ok()?;
        let read = |p: std::path::PathBuf| Some(std::fs::read_to_string(p).ok()?.trim().to_owned());
        at.ancestors()
            .find_map(|dir| Some((read(dir.join("idVendor"))?, read(dir.join("idProduct"))?)))
    }

    /// Runs smartctl with `args`, again as SATA behind a USB bridge if it
    /// did not recognise the bridge, then as what the bridge's maker needs
    /// ([`bridge_types`]).
    fn smartctl_any(disk: &Path, args: &[&str]) -> Result<Value, String> {
        crate::stick::asking(disk, || ask_smartctl(disk, args))
    }

    fn ask_smartctl(disk: &Path, args: &[&str]) -> Result<Value, String> {
        let json = smartctl(disk, args, None)?;
        if unknown_usb_bridge(&json) {
            if let Ok(sat) = smartctl(disk, args, Some("sat")) {
                // A device that refuses ATA pass-through (a USB stick)
                // reads as asleep; ask again, with the same power-mode
                // query only (it wakes nothing), to tell.
                let refused = in_standby(&sat) && sat_refused(disk);
                if !refused && (in_standby(&sat) || answers(&sat)) {
                    return Ok(sat);
                }
                let ids = usb_ids(disk);
                let vendor = ids.as_ref().map_or("", |(v, _)| v.as_str());
                for kind in bridge_types(vendor) {
                    if smartctl(disk, &["-i", "-H", "-A"], Some(kind)).is_ok_and(|a| answers(&a)) {
                        return smartctl(disk, args, Some(kind));
                    }
                }
                if refused {
                    let which = ids.map_or_else(String::new, |(v, p)| format!(", {v}:{p},"));
                    return Ok(serde_json::json!({
                        "smartctl": { "messages": [{
                            "string": format!(
                                "its USB connection{which} does not pass health data (SMART) through"
                            ),
                            "severity": "information"
                        }]}
                    }));
                }
                return Ok(sat);
            }
        }
        Ok(json)
    }

    /// Reads `disk`'s health now (without waking it if spun down).
    pub fn read(disk: &Path, limits: &Limits) -> DiskHealth {
        // eMMC and SD cards have no SMART: smartctl only says it cannot
        // tell the device type.
        let mmc = disk
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("mmcblk"));
        let mut health = if mmc {
            DiskHealth {
                state: HealthState::Unavailable,
                note: Some("eMMC and SD storage report no health data (SMART)".into()),
                ..DiskHealth::default()
            }
        } else {
            match smartctl_any(disk, &["-a", "-n", "standby"]) {
                Ok(json) => assess(&json, limits),
                Err(e) => DiskHealth {
                    note: Some(e),
                    ..DiskHealth::default()
                },
            }
        };
        health.checked_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        health
    }

    /// Reads `disk`'s self-tests: the one running, and its log. Wakes the
    /// disk if `wake`; otherwise a spun-down disk is reported as such.
    pub fn self_tests(disk: &Path, wake: bool) -> SelfTests {
        let mut args = vec!["-c", "-l", "selftest"];
        if !wake {
            args.extend(["-n", "standby"]);
        }
        match smartctl_any(disk, &args) {
            Ok(json) if in_standby(&json) => SelfTests {
                note: Some("spun down; not woken to read it".into()),
                ..SelfTests::default()
            },
            Ok(json) => parse_self_tests(&json),
            Err(e) => SelfTests {
                note: Some(e),
                ..SelfTests::default()
            },
        }
    }

    /// Starts a self-test on `disk`, or stops the one running.
    pub fn start_self_test(disk: &Path, test: SelfTest) -> Result<(), String> {
        let arg = match test {
            SelfTest::Short => "-t short",
            SelfTest::Long => "-t long",
            SelfTest::Abort => "-X",
        };
        let args: Vec<&str> = arg.split(' ').collect();
        let json = smartctl_any(disk, &args)?;
        match command_failed(&json) {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ata(attrs: &[(u64, u64)], temp: i64, passed: bool, exit: u64) -> Value {
        json!({
            "smartctl": { "exit_status": exit },
            "model_name": "WDC WD80EFAX",
            "serial_number": "VGH1",
            "rotation_rate": 5400,
            "smart_status": { "passed": passed },
            "temperature": { "current": temp },
            "power_on_time": { "hours": 20000 },
            "ata_smart_attributes": { "table": attrs.iter().map(|(id, raw)| json!({
                "id": id, "raw": { "value": raw, "string": raw.to_string() }
            })).collect::<Vec<_>>() }
        })
    }

    #[test]
    fn makers_commands_are_for_their_own_bridges() {
        assert_eq!(bridge_types("152d")[0], "sntjmicron");
        assert!(bridge_types("0781").is_empty(), "a flash stick's maker");
        assert!(bridge_types("").is_empty());
        assert!(answers(&ata(&[(5, 0)], 30, true, 0)));
        assert!(answers(
            &json!({"nvme_smart_health_information_log": {"temperature": 40}})
        ));
        let refused = json!({"smartctl": {"exit_status": 2, "messages": [{"string": "x"}]}});
        assert!(!answers(&refused));
    }

    #[test]
    fn healthy_and_sick_disks() {
        let l = Limits::default();
        let ok = assess(
            &ata(&[(5, 0), (197, 0), (198, 0), (199, 0)], 34, true, 0),
            &l,
        );
        assert_eq!(ok.state, HealthState::Ok);
        assert_eq!(ok.summary(), "ok, 34 °C");
        assert_eq!(ok.rotational, Some(true));
        assert_eq!(ok.power_on_hours, Some(20000));

        let pending = assess(&ata(&[(5, 3), (197, 8), (199, 0)], 38, true, 0), &l);
        assert_eq!(pending.state, HealthState::Warning);
        assert_eq!(
            pending.problems,
            ["8 sectors pending reallocation", "3 reallocated sectors"]
        );
        assert_eq!(
            pending.summary(),
            "warning, 38 °C: 8 sectors pending reallocation (+1 more)"
        );

        let crc = assess(&ata(&[(199, 1)], 30, true, 0), &l);
        assert_eq!(
            crc.problems,
            ["1 link CRC error (check the cable or USB link)"]
        );

        let bad = assess(&ata(&[(198, 2)], 30, true, 0), &l);
        assert_eq!(bad.state, HealthState::Failing);

        let failing = assess(&ata(&[], 30, false, 0x08), &l);
        assert_eq!(failing.state, HealthState::Failing);
        assert_eq!(failing.problems, ["SMART reports the disk is failing"]);

        let prefail = assess(&ata(&[], 30, true, 0x10), &l);
        assert_eq!(prefail.state, HealthState::Failing);

        let warm = assess(&ata(&[], 47, true, 0), &l);
        assert_eq!(warm.state, HealthState::Warning);
        let hot = assess(&ata(&[], 56, true, 0), &l);
        assert_eq!(hot.state, HealthState::Failing);
        assert_eq!(hot.problems, ["56 °C: too hot (limit 55 °C)"]);
    }

    #[test]
    fn ssd_limits_and_nvme() {
        let l = Limits::default();
        let mut ssd = ata(&[], 50, true, 0);
        ssd["rotation_rate"] = json!(0);
        assert_eq!(
            assess(&ssd, &l).state,
            HealthState::Ok,
            "50 °C is fine for an SSD"
        );

        let nvme = json!({
            "smartctl": { "exit_status": 0 },
            "model_name": "Samsung SSD 980",
            "smart_status": { "passed": true },
            "nvme_smart_health_information_log": {
                "critical_warning": 0, "temperature": 41, "percentage_used": 93, "media_errors": 0
            }
        });
        let h = assess(&nvme, &l);
        assert_eq!(h.rotational, Some(false));
        assert_eq!(h.temperature, Some(41));
        assert_eq!(h.state, HealthState::Warning);
        assert_eq!(h.problems, ["93% of its rated endurance used"]);
    }

    #[test]
    fn acknowledged_counts() {
        let l = Limits::default();
        let mut sick = assess(&ata(&[(5, 3), (197, 8)], 38, true, 0), &l);
        let ack = Acknowledged::of(&sick).unwrap();
        ack.apply(&mut sick);
        assert_eq!(sick.state, HealthState::Ok);
        assert!(sick.problems.is_empty());
        assert_eq!(
            sick.acknowledged,
            ["8 sectors pending reallocation", "3 reallocated sectors"]
        );
        sick.unacknowledge();
        assert_eq!(sick.state, HealthState::Warning);

        // A count that grew warns again; the others stay acknowledged.
        let mut worse = assess(&ata(&[(5, 4), (197, 8)], 38, true, 0), &l);
        ack.apply(&mut worse);
        assert_eq!(worse.state, HealthState::Warning);
        assert_eq!(worse.problems, ["4 reallocated sectors"]);
        // Warm still warns, and failing counts cannot be acknowledged.
        let mut warm = assess(&ata(&[(5, 3), (198, 1)], 50, true, 0), &l);
        ack.apply(&mut warm);
        assert_eq!(warm.state, HealthState::Failing);
        assert_eq!(warm.acknowledged, ["3 reallocated sectors"]);
        assert_eq!(
            Acknowledged::of(&assess(&ata(&[(5, 0)], 30, true, 0), &l)),
            None
        );

        let dir = std::env::temp_dir().join(format!("paritas-acks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("health-acks.json");
        let acks = Acknowledgements::new(Some(file.clone()));
        acks.set("VGH1", Some(ack)).unwrap();
        let mut again = assess(&ata(&[(5, 3)], 30, true, 0), &l);
        Acknowledgements::new(Some(file.clone())).apply(&mut again);
        assert_eq!(again.state, HealthState::Ok, "kept in the file, by serial");
        acks.set("VGH1", None).unwrap();
        let mut forgotten = assess(&ata(&[(5, 3)], 30, true, 0), &l);
        Acknowledgements::new(Some(file)).apply(&mut forgotten);
        assert_eq!(forgotten.state, HealthState::Warning);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn attribute_tables() {
        let json = json!({
            "ata_smart_attributes": { "table": [
                { "id": 5, "name": "Reallocated_Sector_Ct", "value": 100, "worst": 100,
                  "thresh": 10, "when_failed": "", "raw": { "value": 3, "string": "3" } },
                { "id": 3, "name": "Spin_Up_Time", "value": 20, "worst": 18, "thresh": 21,
                  "when_failed": "In_the_past", "raw": { "value": 9000, "string": "9000 (avg 8000)" } }
            ]}
        });
        let a = attributes(&json);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].id, Some(5));
        assert_eq!(
            (a[0].value, a[0].worst, a[0].threshold),
            (Some(100), Some(100), Some(10))
        );
        assert_eq!(a[0].failed, None);
        assert_eq!(a[1].raw, "9000 (avg 8000)");
        assert_eq!(a[1].failed.as_deref(), Some("past"));

        let nvme = json!({ "nvme_smart_health_information_log": {
            "media_errors": 0, "temperature_sensors": [40, 45], "note": "x"
        }});
        let a = attributes(&nvme);
        let names: Vec<&str> = a.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Media errors", "Temperature sensors"]);
        assert_eq!(a[1].raw, "40, 45");
    }

    #[test]
    fn standby_and_unavailable() {
        let l = Limits::default();
        let standby = json!({
            "smartctl": { "exit_status": 2, "messages": [
                { "string": "Device is in STANDBY mode, exit(2)", "severity": "information" }
            ]}
        });
        assert!(in_standby(&standby));
        assert_eq!(assess(&standby, &l).state, HealthState::Standby);

        // A Hyper-V virtual disk: identified, but no SMART at all.
        let virt = json!({
            "smartctl": { "exit_status": 2 },
            "scsi_model_name": "Msft Virtual Disk",
            "rotation_rate": 0
        });
        let h = assess(&virt, &l);
        assert_eq!(h.state, HealthState::Unavailable);
        assert_eq!(h.model.as_deref(), Some("Msft Virtual Disk"));
        assert_eq!(h.summary(), "unavailable (the disk reports no SMART data)");

        let usb = json!({
            "smartctl": { "exit_status": 1, "messages": [
                { "string": "/dev/sdb: Unknown USB bridge [0x152d:0x0578 (0x214)]", "severity": "error" }
            ]}
        });
        assert!(unknown_usb_bridge(&usb));
        // A USB stick that refuses ATA pass-through, and a sleeping disk
        // that answers it.
        assert!(passthrough_refused(
            "REPORT-IOCTL: Device=/dev/sda Command=CHECK POWER MODE returned -1 errno=5 \
             [scsi error unsupported scsi opcode]\nDevice is in SLEEP mode, exit(2)"
        ));
        assert!(!passthrough_refused(
            "REPORT-IOCTL: Device=/dev/sdb Command=CHECK POWER MODE returned 0\n\
             Device is in STANDBY mode, exit(2)"
        ));
        assert_eq!(assess(&usb, &l).state, HealthState::Unavailable);

        // A SAS disk: grown defects count as reallocated sectors.
        let sas = json!({
            "smartctl": { "exit_status": 0 },
            "smart_status": { "passed": true },
            "temperature": { "current": 30 },
            "scsi_grown_defect_list": 12
        });
        assert_eq!(assess(&sas, &l).problems, ["12 reallocated sectors"]);
    }

    #[test]
    fn temperatures_of_three_days() {
        let log = HealthLog::new(None);
        let mut h = DiskHealth {
            state: HealthState::Ok,
            serial: Some("A1".into()),
            ..DiskHealth::default()
        };
        // Every 30 minutes for four days, and one asked for in between.
        for i in 0..4 * 48 {
            h.checked_at = 1_000_000 + i * 1800;
            h.temperature = Some(30 + (i % 5) as i64);
            log.record(&h).unwrap();
            h.checked_at += 60;
            h.temperature = Some(99);
            log.record(&h).unwrap();
        }
        let kept = log.warmth(&h);
        assert_eq!(kept.len(), 3 * 48);
        assert!(kept.iter().all(|(_, t)| (30..35).contains(t)));
        assert_eq!(kept.last().unwrap().0 + 60, h.checked_at);
        // Asleep, it says nothing; another disk has its own.
        h.state = HealthState::Standby;
        h.checked_at += 1800;
        log.record(&h).unwrap();
        assert_eq!(log.warmth(&h).len(), 3 * 48);
        h.serial = Some("B2".into());
        assert!(log.warmth(&h).is_empty());
        // A clock put back begins anew.
        h.state = HealthState::Ok;
        h.serial = Some("A1".into());
        h.checked_at = 500;
        log.record(&h).unwrap();
        assert_eq!(log.warmth(&h), [(500, 99)]);
    }

    #[test]
    fn history_records_changes_and_daily() {
        let dir = std::env::temp_dir().join(format!("paritas-health-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = HealthLog::new(Some(dir.clone()));
        let mut h = DiskHealth {
            state: HealthState::Ok,
            checked_at: 1_000_000,
            model: Some("WDC WD80/EFAX".into()),
            serial: Some("ABC 123".into()),
            temperature: Some(34),
            reallocated: Some(0),
            ..DiskHealth::default()
        };
        assert_eq!(history_key(&h).unwrap(), "WDC_WD80_EFAX_ABC_123");
        assert!(log.record(&h).unwrap());
        // Warmer, an hour later: nothing new.
        h.checked_at += 3600;
        h.temperature = Some(40);
        assert!(!log.record(&h).unwrap());
        // A sector reallocated: kept.
        h.checked_at += 3600;
        h.reallocated = Some(1);
        h.state = HealthState::Warning;
        assert!(log.record(&h).unwrap());
        // Spun down: not kept.
        h.state = HealthState::Standby;
        assert!(!log.record(&h).unwrap());
        // A day on: kept, and found by a new log (after a restart).
        h.state = HealthState::Warning;
        h.checked_at += RECORD_EVERY;
        let again = HealthLog::new(Some(dir.clone()));
        assert!(again.record(&h).unwrap());
        let records = again.read(&h);
        assert_eq!(records.len(), 3);
        assert_eq!(records[1].reallocated, Some(1));
        assert_eq!(records[2].temperature, Some(40));
        // No serial: no history.
        h.serial = None;
        assert!(!again.record(&h).unwrap());
        assert!(again.read(&h).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_is_trimmed() {
        let dir = std::env::temp_dir().join(format!("paritas-health-trim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("d.jsonl");
        for i in 0..20 {
            append_capped(
                &file,
                &HealthRecord {
                    time: i,
                    ..HealthRecord::default()
                },
                20,
            )
            .unwrap();
        }
        let records = read_records(&file);
        assert_eq!(records.len(), 15);
        assert_eq!(records.last().unwrap().time, 19);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ata_self_tests() {
        let running = json!({
            "smartctl": {"exit_status": 0},
            "ata_smart_data": {
                "capabilities": {"self_tests_supported": true},
                "self_test": {
                    "status": {"value": 249, "string": "in progress, 90% remaining", "remaining_percent": 90},
                    "polling_minutes": {"short": 2, "extended": 754}
                }
            },
            "ata_smart_self_test_log": {"standard": {"table": [
                {"type": {"value": 2, "string": "Extended offline"},
                 "status": {"value": 121, "string": "Completed: read failure", "passed": false},
                 "lifetime_hours": 4021, "lba": 123456},
                {"type": {"value": 1, "string": "Short offline"},
                 "status": {"value": 0, "string": "Completed without error", "passed": true},
                 "lifetime_hours": 4000}
            ]}}
        });
        let t = parse_self_tests(&running);
        assert!(t.supported);
        assert_eq!(t.running, Some(90));
        assert_eq!(t.minutes, Some((2, 754)));
        assert_eq!(t.log.len(), 2);
        assert_eq!(t.log[0].passed, Some(false));
        assert_eq!(t.log[0].lba, Some(123456));
        assert_eq!(t.log[1].kind, "Short offline");
        let mut idle = running.clone();
        idle["ata_smart_data"]["self_test"]["status"] =
            json!({"value": 0, "string": "completed without error", "passed": true});
        assert_eq!(parse_self_tests(&idle).running, None);
    }

    #[test]
    fn nvme_and_missing_self_tests() {
        let nvme = json!({
            "smartctl": {"exit_status": 0},
            "nvme_self_test_log": {
                "current_self_test_operation": {"value": 1, "string": "Short self-test in progress"},
                "current_self_test_completion_percent": 30,
                "table": [
                    {"self_test_code": {"value": 1, "string": "Short"},
                     "self_test_result": {"value": 0, "string": "Completed without error"},
                     "power_on_hours": 10},
                    {"self_test_code": {"value": 2, "string": "Extended"},
                     "self_test_result": {"value": 1, "string": "Aborted: Self-test command"},
                     "power_on_hours": 9},
                    {"self_test_code": {"value": 2, "string": "Extended"},
                     "self_test_result": {"value": 7, "string": "Completed: failed segment"},
                     "power_on_hours": 8}
                ]
            }
        });
        let t = parse_self_tests(&nvme);
        assert_eq!(t.running, Some(70));
        assert_eq!(
            t.log.iter().map(|e| e.passed).collect::<Vec<_>>(),
            [Some(true), None, Some(false)]
        );
        let none = json!({"smartctl": {"exit_status": 4, "messages": [{"string": "SMART not supported"}]}});
        let t = parse_self_tests(&none);
        assert!(!t.supported);
        assert_eq!(t.note.as_deref(), Some("SMART not supported"));
        assert_eq!(
            command_failed(&none).as_deref(),
            Some("SMART not supported")
        );
        assert_eq!(command_failed(&nvme), None);
    }
}
