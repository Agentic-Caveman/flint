//! Native, bounded find output actions. Metadata is supplied by the already
//! authorized walker. Formatting never opens the display path or follows links.
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindOutput {
    NulPath,
    BasenameLine,
    SizePathLine,
    ModifiedPathLine,
}
impl FindOutput {
    pub(super) fn from_format(format: &str) -> Option<Self> {
        match format {
            r"%f\n" => Some(Self::BasenameLine),
            r"%s\t%p\n" => Some(Self::SizePathLine),
            r"%T@ %p\n" => Some(Self::ModifiedPathLine),
            _ => None,
        }
    }
    /// The record is returned as a unit: never emit a fabricated size/time
    /// or half a record for an entry whose metadata the broker withheld.
    pub(super) fn record(
        self,
        display: &str,
        len: Option<u64>,
        modified: Option<SystemTime>,
    ) -> Option<String> {
        Some(match self {
            Self::NulPath => format!("{display}\0"),
            Self::BasenameLine => {
                let separator = |c| c == '/' || (cfg!(windows) && c == '\\');
                let stripped = display.trim_end_matches(separator);
                // GNU basename preserves one terminal separator, not all of them.
                let name = stripped.rsplit(separator).next().unwrap_or("");
                let tail = display.get(stripped.len()..).and_then(|s| s.chars().next());
                match tail {
                    Some(sep) => format!("{name}{sep}\n"),
                    None => format!("{name}\n"),
                }
            }
            Self::SizePathLine => format!("{}\t{display}\n", len?),
            Self::ModifiedPathLine => {
                let ns = match modified?.duration_since(SystemTime::UNIX_EPOCH) {
                    Ok(d) => d.as_nanos() as i128,
                    Err(e) => -(e.duration().as_nanos() as i128),
                };
                // Git for Windows findutils 4.10 exposes MSYS's signed tv_nsec
                // before 1970. Unix stat uses a normalized, nonnegative tv_nsec.
                let (sec, sub) = if cfg!(windows) {
                    (ns / 1_000_000_000, ns % 1_000_000_000)
                } else {
                    (ns.div_euclid(1_000_000_000), ns.rem_euclid(1_000_000_000))
                };
                format!("{sec}.{sub:09}0 {display}\n")
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_format_keeps_record_bytes_and_never_invents_metadata() {
        assert_eq!(
            FindOutput::NulPath.record("a b", None, None).as_deref(),
            Some("a b\0")
        );
        assert_eq!(
            FindOutput::BasenameLine
                .record("tree/sub///", None, None)
                .as_deref(),
            Some("sub/\n")
        );
        assert_eq!(
            FindOutput::SizePathLine
                .record("f", Some(0), None)
                .as_deref(),
            Some("0\tf\n")
        );
        assert!(
            FindOutput::ModifiedPathLine
                .record("f", Some(1), None)
                .is_none()
        );
        assert!(FindOutput::SizePathLine.record("f", None, None).is_none());
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(123456700);
        assert_eq!(
            FindOutput::ModifiedPathLine
                .record("f", None, Some(t))
                .as_deref(),
            Some("0.1234567000 f\n")
        );
        #[cfg(windows)]
        assert_eq!(
            FindOutput::ModifiedPathLine
                .record(
                    "f",
                    None,
                    Some(SystemTime::UNIX_EPOCH - std::time::Duration::from_nanos(100))
                )
                .as_deref(),
            Some("0.-000001000 f\n")
        );
        assert!(FindOutput::from_format("%m").is_none());
    }
}
