//! `paritas`: create and inspect Paritas arrays.
//!
//! For now this works on the disks directly. Once `paritasd` runs as a
//! service, the commands that change a running array will go through it.

use clap::{Parser, Subcommand};
use paritas_core::engine::ops::CheckPolicy;
use paritas_core::engine::plan::WriteMode;
use paritas_core::format::Uuid;
use paritas_core::format::superblock::{CopyStatus, MemberState};
use paritas_core::recovery::Member;
use paritasd::array::{CreateSpec, create, inspect};
use paritasd::device::BlockDevice;
use paritasd::runtime::{Array, StartOptions};
use paritasd::scan::{Probe, candidates, probe, probe_all};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(
    name = "paritas",
    version,
    about = "Create and inspect Paritas parity arrays"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List member disks found on this system (or on the named devices).
    Scan {
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Create a new array. Destroys everything on the named disks.
    Create {
        /// A parity disk, in row order (P, then Q, …). Repeat for more.
        #[arg(long = "parity", required = true)]
        parity: Vec<PathBuf>,
        /// A data disk, in slot order. Repeat for more.
        #[arg(long = "data", required = true)]
        data: Vec<PathBuf>,
        /// Region size for write tracking, e.g. 64M or 1G.
        #[arg(long, value_parser = parse_size, default_value = "64M")]
        region_size: u64,
        /// Allow disks that are not blank (have a partition table or other data).
        #[arg(long)]
        force: bool,
    },
    /// Start the array, repair parity after an unclean stop, run any pending
    /// rebuilds, and stop it cleanly. Ctrl-C stops cleanly after the current step.
    Run {
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Replace a missing member with a new disk (destroying its contents),
    /// rebuild onto it, and stop the array cleanly. Ctrl-C stops cleanly
    /// after the current step; `run` or `serve` resumes the rebuild.
    Replace {
        /// The member to replace, as `status` names it: disk1, disk2, …, P,
        /// Q, or parity3 and up.
        member: String,
        /// The new disk. It may be the member's own stale disk, to re-add it.
        disk: PathBuf,
        /// Allow a disk that is not blank (has a partition table or other data).
        #[arg(long)]
        force: bool,
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Start the array, check its parity, and stop it cleanly.
    Check {
        /// What to do about mismatches: report, rewrite (parity) or repair
        /// (fix the member identified as corrupt, data or parity).
        #[arg(long, value_parser = ["report", "rewrite", "repair"], default_value = "report")]
        policy: String,
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Start the array and serve each data disk as a block device
    /// (/dev/ublkb<slot>) until Ctrl-C, running pending rebuilds in the
    /// background. Linux only.
    Serve {
        /// How writes update parity: rmw (read-modify-write: reads the old
        /// data and parity, touching only the target and parity disks) or
        /// reconstruct (reads every other data disk instead; no reads from
        /// the target disk, but every disk spins).
        #[arg(long, value_parser = ["rmw", "reconstruct"], default_value = "rmw")]
        write_mode: String,
        /// Queues (and threads) per device. Defaults to the number of CPUs, at most 4.
        #[arg(long)]
        queues: Option<u16>,
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
    /// Show an array's members and health, as recorded on its disks.
    Status {
        /// Which array, if disks from several are present.
        #[arg(long)]
        array: Option<String>,
        /// Devices to probe instead of scanning every disk.
        devices: Vec<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Scan { devices } => scan(devices),
        Command::Create {
            parity,
            data,
            region_size,
            force,
        } => create_cmd(parity, data, region_size, force),
        Command::Status { array, devices } => status(array, devices),
        Command::Run { array, devices } => run(array, devices),
        Command::Replace {
            member,
            disk,
            force,
            array,
            devices,
        } => replace(&member, disk, force, array, devices),
        Command::Serve {
            write_mode,
            queues,
            array,
            devices,
        } => serve(&write_mode, queues, array, devices),
        Command::Check {
            policy,
            array,
            devices,
        } => check(&policy, array, devices),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("paritas: {e}");
            ExitCode::FAILURE
        }
    }
}

type CmdResult = Result<(), Box<dyn std::error::Error>>;

fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (digits, shift) = match s.chars().last() {
        Some('K' | 'k') => (&s[..s.len() - 1], 10),
        Some('M' | 'm') => (&s[..s.len() - 1], 20),
        Some('G' | 'g') => (&s[..s.len() - 1], 30),
        _ => (s, 0),
    };
    let n: u64 = digits.parse().map_err(|_| format!("bad size '{s}'"))?;
    n.checked_shl(shift)
        .filter(|v| v >> shift == n)
        .ok_or_else(|| format!("size '{s}' too large"))
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn devices_or_scan(devices: Vec<PathBuf>) -> Result<Vec<PathBuf>, paritasd::Error> {
    if devices.is_empty() {
        candidates()
    } else {
        Ok(devices)
    }
}

fn member_name(m: Member) -> String {
    match m {
        Member::Parity(0) => "parity P".into(),
        Member::Parity(1) => "parity Q".into(),
        Member::Parity(r) => format!("parity {}", r + 1),
        Member::Data(s) => format!("disk {}", s + 1),
    }
}

fn scan(devices: Vec<PathBuf>) -> CmdResult {
    let probes = probe_all(&devices_or_scan(devices)?);
    let mut any = false;
    for (path, p) in &probes {
        match p {
            Probe::NotMember => {}
            Probe::Member {
                superblock,
                copies,
                gpt_needs_repair,
            } => {
                any = true;
                let e = superblock.this_member();
                let mut notes = Vec::new();
                if *copies != CopyStatus::BothCurrent {
                    notes.push(format!("{copies:?}"));
                }
                if *gpt_needs_repair {
                    notes.push("primary GPT damaged".into());
                }
                println!(
                    "{:<14} array {}  {:<9} {:<10} gen {:<4} {:>10}  {}",
                    path.display(),
                    superblock.array_uuid,
                    member_name(e.member),
                    format!("{:?}", e.state).to_lowercase(),
                    superblock.generation,
                    human(e.data_region_bytes),
                    notes.join(", ")
                );
            }
            Probe::Unusable(err) => {
                any = true;
                println!("{:<14} unusable: {err}", path.display());
            }
        }
    }
    if !any {
        println!("no Paritas disks found");
    }
    Ok(())
}

/// Whether a disk's first and last MiB are all zeros.
fn is_blank(path: &Path) -> Result<bool, paritasd::Error> {
    let dev = BlockDevice::open(path, false)?;
    let chunk = (1u64 << 20).min(dev.size() / 2);
    let chunk = chunk - chunk % 4096;
    let mut buf = vec![0u8; chunk as usize];
    let end = dev.size() - dev.size() % 4096;
    for offset in [0, end - chunk] {
        dev.read_at(&mut buf, offset)?;
        if buf.iter().any(|&b| b != 0) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn create_cmd(
    parity: Vec<PathBuf>,
    data: Vec<PathBuf>,
    region_size: u64,
    force: bool,
) -> CmdResult {
    if !force {
        for path in parity.iter().chain(&data) {
            if !is_blank(path)? {
                let what = match probe(path) {
                    Probe::Member { superblock, .. } => {
                        format!("a member of array {}", superblock.array_uuid)
                    }
                    _ => "not blank (it has a partition table or other data)".into(),
                };
                return Err(format!(
                    "{} is {what}; pass --force to destroy its contents",
                    path.display()
                )
                .into());
            }
        }
    }
    let sb = create(&CreateSpec {
        parity,
        data,
        region_size,
    })?;
    println!("created array {}", sb.array_uuid);
    println!("parity will be computed when the array first starts; until then it is unprotected");
    Ok(())
}

fn parse_array(array: Option<String>) -> Result<Option<Uuid>, String> {
    array
        .map(|s| parse_uuid(&s).ok_or_else(|| format!("bad array UUID '{s}'")))
        .transpose()
}

/// Prints progress at most every two seconds, with a rate.
struct Meter {
    label: String,
    started: Instant,
    last: Option<Instant>,
}

impl Meter {
    fn new(label: impl Into<String>) -> Meter {
        Meter {
            label: label.into(),
            started: Instant::now(),
            last: None,
        }
    }

    /// `done` and `total` in bytes, or in units if `bytes` is false.
    fn update(&mut self, done: u64, total: u64, start: u64, bytes: bool) {
        let now = Instant::now();
        let finished = done >= total;
        if !finished && self.last.is_some_and(|t| now - t < Duration::from_secs(2)) {
            return;
        }
        self.last = Some(now);
        let pct = 100.0 * done as f64 / total.max(1) as f64;
        if bytes {
            let secs = (now - self.started).as_secs_f64().max(1e-3);
            let rate = (done - start) as f64 / secs;
            println!(
                "{}: {pct:5.1}%  {} of {}  {}/s",
                self.label,
                human(done),
                human(total),
                human(rate as u64)
            );
        } else {
            println!("{}: {pct:5.1}%  {done} of {total}", self.label);
        }
    }
}

fn start_array(
    array: Option<String>,
    devices: Vec<PathBuf>,
) -> Result<Array, Box<dyn std::error::Error>> {
    start_array_with(array, devices, WriteMode::Auto)
}

fn start_array_with(
    array: Option<String>,
    devices: Vec<PathBuf>,
    write_mode: WriteMode,
) -> Result<Array, Box<dyn std::error::Error>> {
    let options = StartOptions {
        array: parse_array(array)?,
        write_mode,
    };
    let (started, report) = Array::start(probe_all(&devices_or_scan(devices)?), &options)?;
    let sb = started.superblock();
    println!(
        "started array {} (generation {})",
        sb.array_uuid, sb.generation
    );
    for (path, e) in &report.unusable {
        println!("warning: {} is unusable: {e}", path.display());
    }
    for (path, what) in &report.repaired {
        println!("repaired {}: {what}", path.display());
    }
    for m in &report.newly_missing {
        println!(
            "{} was not found and is now marked missing",
            member_name(*m)
        );
    }
    for (m, path) in &report.stale {
        println!(
            "{} ({}) is out of date and must be rebuilt",
            member_name(*m),
            path.display()
        );
    }
    if !report.was_clean {
        if report.bitmap_lost {
            println!(
                "the array was not stopped cleanly and no write record survived: resyncing all parity"
            );
        } else {
            println!(
                "the array was not stopped cleanly: resyncing {} region(s)",
                report.dirty_regions
            );
        }
        let mut meter = Meter::new("resync");
        let fixed = started.resync(|done, total| meter.update(done, total, 0, false))?;
        println!(
            "resync done: {} parity byte(s) corrected{}",
            fixed.mismatched,
            if fixed.skipped.is_empty() {
                String::new()
            } else {
                format!(", {} range(s) could not be checked", fixed.skipped.len())
            }
        );
    }
    Ok(started)
}

fn stop_array(array: Array) -> CmdResult {
    let sb = array.stop()?;
    println!("stopped cleanly (generation {})", sb.generation);
    Ok(())
}

fn interrupt_flag() -> Result<Arc<AtomicBool>, Box<dyn std::error::Error>> {
    let flag = Arc::new(AtomicBool::new(false));
    let f = flag.clone();
    ctrlc::set_handler(move || {
        if f.swap(true, Ordering::SeqCst) {
            eprintln!("still finishing the current step; it will stop shortly");
        } else {
            eprintln!("stopping after the current step...");
        }
    })?;
    Ok(flag)
}

fn run(array: Option<String>, devices: Vec<PathBuf>) -> CmdResult {
    let stop = interrupt_flag()?;
    let started = start_array(array, devices)?;
    run_operations(&started, &stop)?;
    report_health(&started);
    stop_array(started)
}

/// Parses a member name as `status` prints it: disk1…, P, Q, parity3….
fn parse_member(s: &str) -> Result<Member, String> {
    let lower = s.trim().to_ascii_lowercase().replace([' ', '-', '_'], "");
    let number = |rest: &str| rest.parse::<usize>().ok().filter(|&n| n >= 1);
    let member = match lower.as_str() {
        "p" | "parityp" => Some(Member::Parity(0)),
        "q" | "parityq" => Some(Member::Parity(1)),
        _ => {
            if let Some(rest) = lower.strip_prefix("disk") {
                number(rest).map(|n| Member::Data(n - 1))
            } else if let Some(rest) = lower.strip_prefix("parity") {
                number(rest).map(|n| Member::Parity(n - 1))
            } else {
                None
            }
        }
    };
    member.ok_or_else(|| {
        format!("bad member '{s}': use a name as `paritas status` shows it, such as disk2, P or Q")
    })
}

fn replace(
    member: &str,
    disk: PathBuf,
    force: bool,
    array: Option<String>,
    devices: Vec<PathBuf>,
) -> CmdResult {
    let member = parse_member(member)?;
    // Check everything that can be checked before starting the array, which
    // writes to its disks.
    let devices = devices_or_scan(devices)?;
    let (inspection, _) = inspect(probe_all(&devices), parse_array(array.clone())?);
    let next = inspection?.assembly.next_superblock();
    let Some(entry) = next.members.iter().find(|e| e.member == member) else {
        return Err(format!("the array has no {}", member_name(member)).into());
    };
    if entry.state != MemberState::Missing {
        return Err(format!(
            "{} is {}; only a missing member can be replaced",
            member_name(member),
            format!("{:?}", entry.state).to_lowercase()
        )
        .into());
    }
    if !force && !is_blank(&disk)? {
        // Its own stale disk, being re-added, needs no --force.
        let what = match probe(&disk) {
            Probe::Member { superblock, .. }
                if superblock.array_uuid == next.array_uuid
                    && superblock.this_member().member == member =>
            {
                None
            }
            Probe::Member { superblock, .. } => Some(format!(
                "{} of array {}",
                member_name(superblock.this_member().member),
                superblock.array_uuid
            )),
            _ => Some("not blank (it has a partition table or other data)".into()),
        };
        if let Some(what) = what {
            return Err(format!(
                "{} is {what}; pass --force to destroy its contents",
                disk.display()
            )
            .into());
        }
    }
    let stop = interrupt_flag()?;
    let started = start_array(array, devices)?;
    let dev = BlockDevice::open(&disk, true)?;
    if let Err(e) = started.replace(member, dev) {
        stop_array(started)?;
        return Err(e.into());
    }
    println!(
        "{} replaced by {}; rebuilding",
        member_name(member),
        disk.display()
    );
    run_operations(&started, &stop)?;
    report_health(&started);
    stop_array(started)
}

/// Runs pending operations with progress until they finish or `stop` is set.
fn run_operations(started: &Array, stop: &AtomicBool) -> CmdResult {
    let mut meter: Option<(Vec<Member>, Meter, u64)> = None;
    while !stop.load(Ordering::SeqCst) {
        let step_started = Instant::now();
        let Some(step) = started.step()? else { break };
        let names: Vec<String> = step.members.iter().map(|&m| member_name(m)).collect();
        let label = format!(
            "{} {}",
            names.join(" + "),
            format!("{:?}", step.state).to_lowercase()
        );
        if meter.as_ref().is_none_or(|(m, ..)| *m != step.members) {
            // Measure the rate from the start of this first step.
            let mut m = Meter::new(label.clone());
            m.started = step_started;
            let start = step.from;
            meter = Some((step.members.clone(), m, start));
        }
        let (_, m, start) = meter.as_mut().unwrap();
        m.update(step.reached, step.total, *start, true);
        if step.done {
            println!("{label}: done");
            meter = None;
        }
    }
    if stop.load(Ordering::SeqCst) && started.has_operations() {
        println!("stopped part-way; `paritas run` or `paritas serve` resumes from here");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn serve(
    write_mode: &str,
    queues: Option<u16>,
    array: Option<String>,
    devices: Vec<PathBuf>,
) -> CmdResult {
    use paritasd::serve::{Event, ServeOptions, serve};
    let mode = match write_mode {
        "reconstruct" => WriteMode::ReconstructWrite,
        _ => WriteMode::ReadModifyWrite,
    };
    let stop = interrupt_flag()?;
    let started = start_array_with(array, devices, mode)?;
    report_health(&started);
    let mut options = ServeOptions::default();
    if let Some(q) = queues {
        options.queues = q;
    }
    let mut meter: Option<(Vec<Member>, Meter, u64)> = None;
    let served = serve(started, &options, &stop, |event| match event {
        Event::Started {
            slot,
            device,
            bytes,
            emulated,
        } => println!(
            "{}: {} ({}){}",
            member_name(Member::Data(slot)),
            device.display(),
            human(bytes),
            if emulated {
                ", emulated from parity"
            } else {
                ""
            }
        ),
        Event::Step(step) => {
            let names: Vec<String> = step.members.iter().map(|&m| member_name(m)).collect();
            let label = format!(
                "{} {}",
                names.join(" + "),
                format!("{:?}", step.state).to_lowercase()
            );
            if meter.as_ref().is_none_or(|(m, ..)| *m != step.members) {
                meter = Some((step.members.clone(), Meter::new(label.clone()), step.from));
            }
            let (_, m, start) = meter.as_mut().unwrap();
            m.update(step.reached, step.total, *start, true);
            if step.done {
                println!("{label}: done");
                meter = None;
            }
        }
        Event::StopRefused(why) => eprintln!("{why}; unmount it, then press Ctrl-C again"),
        Event::Error(e) => eprintln!("error: {e}"),
    })?;
    println!("devices stopped");
    report_health(&served);
    stop_array(served)
}

#[cfg(not(target_os = "linux"))]
fn serve(_: &str, _: Option<u16>, _: Option<String>, _: Vec<PathBuf>) -> CmdResult {
    Err("serving the array devices needs Linux (ublk)".into())
}

fn report_health(array: &Array) {
    let h = array.health();
    match h.spare_redundancy {
        None => println!("health: DATA LOST: more disks are unavailable than parity can cover"),
        Some(0) => println!("health: unprotected: another failure loses data"),
        Some(n) => println!("health: can survive {n} more disk failure(s)"),
    }
    for (m, n) in array.read_errors() {
        println!(
            "warning: {} had {n} read error(s), corrected from parity; check its health",
            member_name(m)
        );
    }
}

fn check(policy: &str, array: Option<String>, devices: Vec<PathBuf>) -> CmdResult {
    let policy = match policy {
        "report" => CheckPolicy::Report,
        "rewrite" => CheckPolicy::RewriteParity,
        _ => CheckPolicy::Repair,
    };
    let started = start_array(array, devices)?;
    let mut meter = Meter::new("check");
    let report = started.check(policy, |done, total| meter.update(done, total, 0, true))?;
    if report.checked == 0 {
        println!("nothing could be checked: no parity disk is complete yet");
    } else {
        println!(
            "checked {}: {} mismatched byte(s)",
            human(report.checked),
            report.mismatched
        );
    }
    for (m, n) in &report.attributed {
        println!("  {n} attributed to {}", member_name(*m));
    }
    if report.unattributed > 0 {
        println!(
            "  {} could not be attributed to a single disk",
            report.unattributed
        );
    }
    if !report.skipped.is_empty() {
        println!(
            "  {} range(s) skipped: data disks there are unavailable",
            report.skipped.len()
        );
    }
    if policy == CheckPolicy::Report && report.mismatched > 0 {
        println!("run `paritas check --policy repair` to fix them");
    }
    stop_array(started)
}

fn status(array: Option<String>, devices: Vec<PathBuf>) -> CmdResult {
    let array = parse_array(array)?;
    let (inspection, unusable) = inspect(probe_all(&devices_or_scan(devices)?), array);
    for (path, e) in &unusable {
        println!("warning: {} is unusable: {e}", path.display());
    }
    let inspection = inspection?;
    let a = &inspection.assembly;
    let sb = &a.superblock;
    println!("array      {}", sb.array_uuid);
    println!("generation {}", sb.generation);
    println!(
        "stopped    {}",
        if sb.clean {
            "cleanly"
        } else {
            "uncleanly (parity resync needed)"
        }
    );
    println!("region     {}", human(sb.region_size));
    println!();
    let mut members = sb.members.clone();
    members.sort_by_key(|m| m.member);
    for m in &members {
        let device = a
            .present
            .get(&m.member)
            .map(|p| p.display().to_string())
            .or_else(|| {
                a.stale
                    .get(&m.member)
                    .map(|p| format!("{} (stale)", p.display()))
            })
            .unwrap_or_else(|| "not found".into());
        let progress = if m.state.has_checkpoint() {
            format!(
                "{:.1}%",
                100.0 * m.checkpoint as f64 / m.data_region_bytes as f64
            )
        } else {
            String::new()
        };
        println!(
            "  {:<9} {:<18} {:>10}  {:<12} {}",
            member_name(m.member),
            device,
            human(m.data_region_bytes),
            format!("{:?}", m.state).to_lowercase(),
            progress
        );
    }
    println!();
    let h = a.health();
    match h.spare_redundancy {
        None => println!("health     DATA LOST: more disks are unavailable than parity can cover"),
        Some(0) => println!("health     unprotected: another failure loses data"),
        Some(n) => println!("health     can survive {n} more disk failure(s)"),
    }
    if !h.rebuilding.is_empty() {
        let names: Vec<String> = h.rebuilding.iter().map(|&m| member_name(m)).collect();
        let verb = if names.len() == 1 {
            "finishes"
        } else {
            "finish"
        };
        println!("           until {} {verb} rebuilding", names.join(" and "));
    }
    for (path, what) in &inspection.needs_repair {
        println!(
            "repair     {}: {what} will be rewritten at start",
            path.display()
        );
    }
    for path in &a.foreign {
        println!(
            "foreign    {} belongs to another array or was removed",
            path.display()
        );
    }
    Ok(())
}

fn parse_uuid(s: &str) -> Option<paritas_core::format::Uuid> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        return None;
    }
    let mut b = [0u8; 16];
    for (i, byte) in b.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(paritas_core::format::Uuid(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use paritas_core::format::DEFAULT_REGION_SIZE;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("64M"), Ok(64 << 20));
        assert_eq!(parse_size("1G"), Ok(1 << 30));
        assert_eq!(parse_size("4096"), Ok(4096));
        assert!(parse_size("x").is_err());
        assert!(parse_size("99999999999G").is_err());
        assert_eq!(human(1536), "1.5 KiB");
        assert_eq!(human(DEFAULT_REGION_SIZE), "64.0 MiB");
    }

    #[test]
    fn members() {
        assert_eq!(parse_member("disk1"), Ok(Member::Data(0)));
        assert_eq!(parse_member("Disk 12"), Ok(Member::Data(11)));
        assert_eq!(parse_member("P"), Ok(Member::Parity(0)));
        assert_eq!(parse_member("q"), Ok(Member::Parity(1)));
        assert_eq!(parse_member("parity Q"), Ok(Member::Parity(1)));
        assert_eq!(parse_member("parity3"), Ok(Member::Parity(2)));
        for bad in ["disk0", "disk", "3", "R", "parity0", "diskx"] {
            assert!(parse_member(bad).is_err(), "{bad}");
        }
        // Every name the CLI prints parses back.
        for m in [
            Member::Data(0),
            Member::Data(250),
            Member::Parity(0),
            Member::Parity(1),
            Member::Parity(5),
        ] {
            assert_eq!(parse_member(&member_name(m)), Ok(m));
        }
    }

    #[test]
    fn uuids() {
        let u = paritas_core::format::METADATA_PARTITION_TYPE;
        assert_eq!(parse_uuid(&u.to_string()), Some(u));
        assert_eq!(parse_uuid("zz"), None);
    }
}
