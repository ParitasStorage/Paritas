//! `paritas`: create and inspect Paritas arrays.
//!
//! For now this works on the disks directly. Once `paritasd` runs as a
//! service, the commands that change a running array will go through it.

use clap::{Parser, Subcommand};
use paritas_core::format::superblock::CopyStatus;
use paritas_core::recovery::Member;
use paritasd::array::{CreateSpec, create, inspect};
use paritasd::device::BlockDevice;
use paritasd::scan::{Probe, candidates, probe, probe_all};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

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

fn status(array: Option<String>, devices: Vec<PathBuf>) -> CmdResult {
    let array = array
        .map(|s| parse_uuid(&s).ok_or_else(|| format!("bad array UUID '{s}'")))
        .transpose()?;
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
    fn uuids() {
        let u = paritas_core::format::METADATA_PARTITION_TYPE;
        assert_eq!(parse_uuid(&u.to_string()), Some(u));
        assert_eq!(parse_uuid("zz"), None);
    }
}
