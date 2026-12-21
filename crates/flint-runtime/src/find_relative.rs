//! Only elapsed units are timezone-independent. Do not silently reinterpret
//! GNU calendar days/weeks/months/years as fixed elapsed durations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelativeSeconds(i64);

impl RelativeSeconds {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        let mut words = raw.split_ascii_whitespace();
        let amount: i64 = words.next()?.parse().ok()?;
        let unit = words.next()?.to_ascii_lowercase();
        let factor = match unit.as_str() {
            "second" | "seconds" => 1,
            "minute" | "minutes" => 60,
            "hour" | "hours" => 3600,
            _ => return None,
        };
        let delta = amount.checked_mul(factor)?;
        let delta = match words.next() {
            Some(ago) if ago.eq_ignore_ascii_case("ago") => delta.checked_neg()?,
            None => delta,
            _ => return None,
        };
        words.next().is_none().then_some(Self(delta))
    }

    /// age is invocation_start minus file_mtime, in nanoseconds. Metadata
    /// from the future is legal, and exact threshold equality is excluded.
    pub(super) fn newer_than(self, age: Option<i128>) -> bool {
        age.is_some_and(|nanos| nanos < -i128::from(self.0) * 1_000_000_000)
    }
}

#[cfg(test)]
mod tests {
    use super::RelativeSeconds as Rel;
    #[test]
    fn p206_elapsed_relative_boundary_is_strict_and_uses_one_clock() {
        for (lex, offset) in [
            ("1 hour ago", -3600),
            ("-1 hour ago", 3600),
            ("15 minutes", 900),
            ("-2 SECONDS", -2),
            ("0 seconds ago", 0),
            (" +2 minutes ", 120),
        ] {
            let threshold = Rel::parse(lex).unwrap();
            let age = -(offset as i128) * 1_000_000_000;
            assert!(threshold.newer_than(Some(age - 1)));
            assert!(!threshold.newer_than(Some(age)));
            assert!(!threshold.newer_than(Some(age + 1)));
            assert!(!threshold.newer_than(None));
        }
        for text in [
            "1 day ago",
            "2 months ago",
            "1 hour ago now",
            "hours",
            "-9223372036854775808 hour",
            "NaN hours",
        ] {
            assert!(Rel::parse(text).is_none(), "{text}");
        }
    }
}
