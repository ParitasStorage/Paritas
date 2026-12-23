//! Guest tools: what runs inside a machine so that the server knows its
//! addresses and system, and can shut it down properly.
//!
//! On Linux and BSD that is `qemu-guest-agent`, from the system's own
//! packages: Paritas knows the commands. Windows has neither it nor drivers
//! for a machine's fast hardware; the virtio-win project makes a disc with
//! both, which the server fetches once, when it is first asked for, and
//! puts in the machine's CD drive. Its version and SHA-256 are fixed here.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The version of the disc for Windows.
pub const VERSION: &str = "0.1.302";
/// Where it is fetched from.
pub const URL: &str = "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/archive-virtio/virtio-win-0.1.302-1/virtio-win-0.1.302.iso";
/// Its length.
pub const BYTES: u64 = 877_373_440;
/// Its SHA-256: that of the same file in the project's RPM package.
pub const SHA256: &str = "303f7ae40dad495d6ae474fdc571df58958a4dbc5c37a522d80f9a203867949d";
/// The folder it is kept in, beside those of the machines, whose names
/// cannot start with a dot.
pub const FOLDER: &str = ".guest-tools";

/// The disc's file name.
pub fn file_name() -> String {
    format!("virtio-win-{VERSION}.iso")
}

/// How to install the agent on a kind of system.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestCommands {
    /// The systems.
    pub system: String,
    /// Words that tell them, in an image's name or the system's own.
    pub known_by: Vec<String>,
    /// The commands, each to be run as root.
    pub steps: Vec<String>,
}

impl GuestCommands {
    /// The commands as one line for a user who may use `sudo`.
    pub fn line(&self) -> String {
        let steps: Vec<String> = self.steps.iter().map(|s| format!("sudo {s}")).collect();
        steps.join(" && ")
    }
}

/// The systems whose packages have the agent.
pub fn commands() -> Vec<GuestCommands> {
    const START: &str = "systemctl start qemu-guest-agent";
    [
        (
            "Debian, Ubuntu, Mint, Proxmox",
            &[
                "debian", "ubuntu", "mint", "proxmox", "raspi", "kali", "pop",
            ][..],
            &[
                "apt-get update",
                "apt-get install -y qemu-guest-agent",
                START,
            ][..],
        ),
        (
            "Fedora, RHEL, Rocky, Alma, CentOS",
            &[
                "fedora", "rhel", "red hat", "rocky", "alma", "centos", "oracle",
            ],
            &["dnf install -y qemu-guest-agent", START],
        ),
        (
            "openSUSE, SUSE",
            &["suse", "sles", "leap", "tumbleweed"],
            &["zypper install -y qemu-guest-agent", START],
        ),
        (
            "Arch, Manjaro, EndeavourOS",
            &["arch", "manjaro", "endeavour"],
            &["pacman -S --noconfirm qemu-guest-agent", START],
        ),
        (
            "Alpine",
            &["alpine"],
            &[
                "apk add qemu-guest-agent",
                "rc-update add qemu-guest-agent",
                "rc-service qemu-guest-agent start",
            ],
        ),
        (
            "FreeBSD",
            &["freebsd"],
            &[
                "pkg install -y qemu-guest-agent",
                "sysrc qemu_guest_agent_enable=YES",
                "service qemu-guest-agent start",
            ],
        ),
    ]
    .map(|(system, known_by, steps)| GuestCommands {
        system: system.into(),
        known_by: known_by.iter().map(|w| w.to_string()).collect(),
        steps: steps.iter().map(|s| s.to_string()).collect(),
    })
    .to_vec()
}

/// The guest tools a server has to offer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestTools {
    /// The version of the disc for Windows.
    pub version: String,
    /// Its length.
    pub bytes: u64,
    /// Whether the server has it already.
    pub have: bool,
    /// How much of it has come, in percent, while it is being fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetching: Option<u8>,
    /// For other systems.
    pub commands: Vec<GuestCommands>,
}

/// What a machine's guest agent says of itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guest {
    /// The agent's version.
    pub agent: String,
    /// The system it runs on: `Debian GNU/Linux 13 (trixie)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
}

/// What the agent's answers to `guest-info` and `guest-get-osinfo` say.
/// They come from inside the machine: only plain text, and little of it, is
/// taken.
pub(crate) fn guest(info: &Value, os: Option<&Value>) -> Option<Guest> {
    let text = |v: &Value| -> Option<String> {
        let t: String = v
            .as_str()?
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect();
        Some(t.trim().to_string()).filter(|t| !t.is_empty())
    };
    Some(Guest {
        agent: text(&info["version"])?,
        system: os.and_then(|o| {
            // Windows names its edition apart: `Windows 11 Pro`.
            text(&o["pretty-name"]).or_else(|| text(&o["name"]))
        }),
    })
}

/// Whether the CD drive holds the tools' disc, by QEMU's `query-block`.
pub(crate) fn disc_in(blocks: &Value) -> bool {
    blocks.as_array().into_iter().flatten().any(|b| {
        b["device"] == "cd0"
            && b["inserted"]["file"]
                .as_str()
                .is_some_and(|f| f.ends_with(&format!("{FOLDER}/{}", file_name())))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_an_agent_says() {
        let g = guest(
            &json!({"version": "10.0.2", "supported_commands": []}),
            Some(&json!({"id": "debian", "pretty-name": "Debian GNU/Linux 13 (trixie)"})),
        );
        let g = g.unwrap();
        assert_eq!(g.agent, "10.0.2");
        assert_eq!(g.system.as_deref(), Some("Debian GNU/Linux 13 (trixie)"));
        assert_eq!(guest(&json!({}), None), None);
        let long = "x\u{1b}[31m\n".repeat(200);
        let g = guest(&json!({ "version": long }), None).unwrap();
        assert!(g.agent.len() <= 80 && !g.agent.contains('\u{1b}'));
    }

    #[test]
    fn the_disc() {
        let with = |file: &str| json!([{"device": "cd0", "inserted": {"file": file}}]);
        let ours = format!("/mnt/disk1/vms/{FOLDER}/{}", file_name());
        assert!(disc_in(&with(&ours)));
        assert!(!disc_in(&with("/mnt/user/isos/debian.iso")));
        assert!(!disc_in(&json!([{"device": "cd0"}])));
        assert!(!disc_in(&json!({"status": "running"})));
        assert!(URL.ends_with(&file_name()));
        assert!(crate::docker::check_name(FOLDER).is_err());
    }

    /// The real disc, from the internet: run by hand when it changes.
    #[test]
    #[ignore = "downloads 837 MiB"]
    fn the_disc_is_there() {
        let file = std::env::temp_dir().join(format!("paritas-tools-{}", std::process::id()));
        crate::download::to_file(URL, &file, BYTES, &|_, total| total == BYTES || total == 0)
            .unwrap();
        assert_eq!(crate::update::sha256_file(&file).unwrap(), SHA256);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn commands_can_be_typed() {
        // On the machine's screen, as on a US keyboard, where other
        // layouts have these characters in reach too.
        for c in commands() {
            assert!(
                c.line()
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || " -&_=".contains(c)),
                "{}",
                c.line()
            );
            assert!(c.line().starts_with("sudo "));
        }
    }
}
