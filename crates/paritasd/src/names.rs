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

/// `s` with its first letter in capitals ("disk 2" → "Disk 2").
pub fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// Names in a sentence: "disk 2", "disk 1 and parity P", "disk 1, disk 2
/// and parity P"; data disks alone as "disks 1, 2 and 4".
pub fn list(names: &[String]) -> String {
    let numbers: Option<Vec<&str>> = names.iter().map(|n| n.strip_prefix("disk ")).collect();
    let (prefix, items): (&str, Vec<&str>) = match numbers {
        Some(numbers) if names.len() > 1 => ("disks ", numbers),
        _ => ("", names.iter().map(String::as_str).collect()),
    };
    let joined = match items.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    };
    format!("{prefix}{joined}")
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

/// Parses a member name that may say which array it is of: `parity P of Fast`.
pub fn parse_with_array(s: &str) -> Result<(Member, Option<&str>), String> {
    match s.split_once(" of ") {
        Some((member, array)) => Ok((parse_member(member)?, Some(array.trim()))),
        None => Ok((parse_member(s)?, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_its_array() {
        assert_eq!(parse_with_array("disk2"), Ok((Member::Data(1), None)));
        assert_eq!(
            parse_with_array("Parity P of Array 2"),
            Ok((Member::Parity(0), Some("Array 2")))
        );
        // An array may have that word in its name.
        assert_eq!(
            parse_with_array("parity Q of Best of all"),
            Ok((Member::Parity(1), Some("Best of all")))
        );
        assert!(parse_with_array("lid of Array 2").is_err());
    }

    #[test]
    fn lists() {
        let l = |n: &[&str]| list(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(l(&[]), "");
        assert_eq!(l(&["disk 2"]), "disk 2");
        assert_eq!(l(&["disk 1", "disk 2"]), "disks 1 and 2");
        assert_eq!(
            l(&["disk 1", "disk 2", "disk 3", "disk 4"]),
            "disks 1, 2, 3 and 4"
        );
        assert_eq!(l(&["disk 2", "parity P"]), "disk 2 and parity P");
        assert_eq!(
            l(&["disk 1", "disk 2", "parity Q"]),
            "disk 1, disk 2 and parity Q"
        );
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
