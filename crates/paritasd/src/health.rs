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
        warnings.push(count(
            n,
            "sector pending reallocation",
            "sectors pending reallocation",
        ));
    }
    if let Some(n) = h.uncorrectable.filter(|&n| n > 0) {
        failing.push(count(n, "uncorrectable sector", "uncorrectable sectors"));
    }
    if let Some(n) = h.reallocated.filter(|&n| n > 0) {
        warnings.push(count(n, "reallocated sector", "reallocated sectors"));
    }
    if let Some(n) = h.crc_errors.filter(|&n| n > 0) {
        warnings.push(format!(
            "{} (check the cable or USB link)",
            count(n, "link CRC error", "link CRC errors")
        ));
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

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::path::Path;
    use std::process::{Command, Stdio};

    fn smartctl(disk: &Path, sat: bool) -> Result<Value, String> {
        let mut cmd = Command::new("smartctl");
        cmd.args(["-j", "-a", "-n", "standby"]);
        if sat {
            cmd.args(["-d", "sat"]);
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

    /// Reads `disk`'s health now (without waking it if spun down).
    pub fn read(disk: &Path, limits: &Limits) -> DiskHealth {
        let mut health = match smartctl(disk, false) {
            Ok(json) if unknown_usb_bridge(&json) => match smartctl(disk, true) {
                Ok(sat) => assess(&sat, limits),
                Err(_) => assess(&json, limits),
            },
            Ok(json) => assess(&json, limits),
            Err(e) => DiskHealth {
                note: Some(e),
                ..DiskHealth::default()
            },
        };
        health.checked_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        health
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
}
