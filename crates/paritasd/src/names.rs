//! Member names as users see them: `disk1`, `disk2`, … for data slots (1-based),
//! `P`, `Q`, then `parity3` and up for parity rows.

use paritas_core::format::superblock::MemberState;
use paritas_core::recovery::Member;

/// A member state's name for display: `active`, `missing`, `rebuilding`,
/// `foldingin`, …
pub fn state_name(state: MemberState) -> String {
    format!("{state:?}").to_lowercase()
}

/// A member's name for display: "disk 2", "parity P", "parity 3".
pub fn member_name(m: Member) -> String {
    match m {
        Member::Parity(0) => "parity P".into(),
        Member::Parity(1) => "parity Q".into(),
        Member::Parity(r) => format!("parity {}", r + 1),
        Member::Data(s) => format!("disk {}", s + 1),
    }
}

/// Parses a member name: `disk2`, `P`, `Q`, `parity3`, or a display name
/// from [`member_name`]. Case, spaces, `-` and `_` are ignored.
pub fn parse_member(s: &str) -> Result<Member, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
        // Every name printed parses back.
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
}
