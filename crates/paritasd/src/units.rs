//! Temperatures in the unit the administrator reads. The server measures,
//! compares and keeps degrees Celsius; words with temperatures in them are
//! changed only where they are shown or sent.

/// `text` with every temperature in it (`45 °C`) in Fahrenheit, or, if not
/// `fahrenheit`, those already so in Celsius.
pub fn degrees(text: &str, fahrenheit: bool) -> String {
    let (from, to) = if fahrenheit { ('C', 'F') } else { ('F', 'C') };
    let mark = format!(" °{from}");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(&mark) {
        let (before, after) = rest.split_at(i);
        let digits = before
            .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
            .map_or(0, |i| {
                i + before[i..].chars().next().map_or(1, char::len_utf8)
            });
        // A minus is the number's own unless it joins two (`40-45 °C`).
        let start = match before[..digits].strip_suffix('-') {
            Some(b) if !b.ends_with(|c: char| c.is_alphanumeric()) => digits - 1,
            _ => digits,
        };
        match before[start..].parse::<f64>() {
            Ok(v) => {
                let v = if fahrenheit {
                    v * 9.0 / 5.0 + 32.0
                } else {
                    (v - 32.0) * 5.0 / 9.0
                };
                out.push_str(&before[..start]);
                out.push_str(&format!("{:.0} °{to}", v.round()));
            }
            Err(_) => {
                out.push_str(before);
                out.push_str(&mark);
            }
        }
        rest = &after[mark.len()..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_with_temperatures() {
        let f = |t: &str| degrees(t, true);
        assert_eq!(
            f("56 °C: too hot (limit 55 °C)"),
            "133 °F: too hot (limit 131 °F)"
        );
        assert_eq!(f("ok, 34 °C"), "ok, 93 °F");
        assert_eq!(f("-5 °C and 0 °C"), "23 °F and 32 °F");
        assert_eq!(f("40-45 °C"), "40-113 °F");
        assert_eq!(f("38.5 °C"), "101 °F");
        for same in ["", "no numbers °C", "disk 2: 8 sectors", "°C", "45 C"] {
            assert_eq!(f(same), same);
        }
        assert_eq!(degrees("131 °F", false), "55 °C");
        assert_eq!(degrees("55 °C", false), "55 °C", "as it is");
        // Every whole degree comes back as it was.
        for c in -40..150 {
            let there = degrees(&format!("{c} °C"), true);
            assert_eq!(degrees(&there, false), format!("{c} °C"));
        }
    }
}
