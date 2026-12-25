//! Disk usage is measured from an authorized entry, never inferred from its name or logical length.
use std::collections::HashSet;
use std::io;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DuPlan {
    pub(crate) targets: Vec<String>,
    pub(crate) summarize: bool,
    pub(crate) human_readable: bool,
    pub(crate) units: u64,
    pub(crate) max_depth: Option<usize>,
    pub(crate) apparent: bool,
    pub(crate) one_device: bool,
    pub(crate) count_links: bool,
}

pub(crate) fn parse(args: &[String]) -> Result<DuPlan, String> {
    let mut p = DuPlan {
        targets: vec![],
        summarize: false,
        human_readable: false,
        units: 1024,
        max_depth: None,
        apparent: false,
        one_device: false,
        count_links: false,
    };
    let mut options = true;
    let mut args = args.iter().map(String::as_str);
    fn depth(s: &str) -> Result<usize, String> {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            return Err("du: expected a nonnegative depth".into());
        }
        s.parse().map_err(|_| "du: depth is too large".into())
    }
    while let Some(arg) = args.next() {
        if !options || !arg.starts_with('-') || arg == "-" {
            p.targets.push(arg.into());
            continue;
        }
        match arg {
            "--" => options = false,
            "--summarize" => p.summarize = true,
            "--apparent-size" => p.apparent = true,
            "--human-readable" => p.human_readable = true,
            "--count-links" => p.count_links = true,
            "--one-file-system" => p.one_device = true,
            "--bytes" => {
                p.apparent = true;
                p.units = 1;
                p.human_readable = false;
            }
            "--max-depth" => p.max_depth = Some(depth(args.next().ok_or("du: missing depth")?)?),
            _ if arg.starts_with("--max-depth=") => p.max_depth = Some(depth(&arg[12..])?),
            "--block-size=1" | "-B1" => {
                p.units = 1;
                p.human_readable = false;
            }
            _ if !arg.starts_with("--") => {
                let mut flags = arg[1..].chars();
                while let Some(f) = flags.next() {
                    match f {
                        's' => p.summarize = true,
                        'h' => p.human_readable = true,
                        'm' => {
                            p.units = 1 << 20;
                            p.human_readable = false;
                        }
                        'b' => {
                            p.apparent = true;
                            p.units = 1;
                            p.human_readable = false;
                        }
                        'l' => p.count_links = true,
                        'x' => p.one_device = true,
                        'd' => {
                            let rest = flags.as_str();
                            p.max_depth = Some(depth(if rest.is_empty() {
                                args.next().ok_or("du: missing depth")?
                            } else {
                                rest
                            })?);
                            break;
                        }
                        _ => return Err(format!("du: unsupported option {arg}")),
                    }
                }
            }
            _ => return Err(format!("du: unsupported option {arg}")),
        }
    }
    if p.summarize && p.max_depth.is_some_and(|d| d != 0) {
        return Err("du: summarize conflicts with nonzero max-depth".into());
    }
    if p.targets.is_empty() {
        p.targets.push(".".into());
    }
    Ok(p)
}
impl DuPlan {
    pub(crate) fn visible(&self, depth: usize) -> bool {
        (!self.summarize || depth == 0) && self.max_depth.is_none_or(|d| depth <= d)
    }
    pub(crate) fn format_size(&self, bytes: u64) -> String {
        if !self.human_readable {
            return bytes.div_ceil(self.units).to_string();
        }
        if bytes < 1024 {
            return bytes.to_string();
        }
        // GNU du rounds human-readable usage upward rather than claiming less space.
        let suffix = ["K", "M", "G", "T", "P", "E"];
        let mut unit = 1024u128;
        for s in suffix {
            let b = u128::from(bytes);
            if b <= 1023 * unit || s == "E" {
                let tenths = (b * 10).div_ceil(unit);
                return if tenths < 100 {
                    format!("{}.{}{s}", tenths / 10, tenths % 10)
                } else {
                    format!("{}{s}", b.div_ceil(unit))
                };
            }
            unit *= 1024;
        }
        unreachable!()
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Usage {
    pub(crate) bytes: u64,
    pub(crate) volume: Option<u64>,
    pub(crate) hard_link: Option<u128>,
    pub(crate) directory: bool,
    pub(crate) skip: bool,
}
impl Usage {
    pub(crate) fn skipped() -> Self {
        Self {
            bytes: 0,
            volume: None,
            hard_link: None,
            directory: false,
            skip: true,
        }
    }
}
#[derive(Default)]
pub(crate) struct Seen(HashSet<(u64, u128)>);
impl Seen {
    /// An explicit operand starts on its own volume. A projected empty file
    /// has no physical volume and cannot trigger traversal into another device.
    pub(crate) fn admit(&mut self, entry: Usage, root_volume: Option<u64>, plan: &DuPlan) -> bool {
        if entry.skip
            || plan.one_device && matches!((root_volume,entry.volume),(Some(a),Some(b)) if a!=b)
        {
            return false;
        }
        plan.count_links
            || !matches!((entry.volume,entry.hard_link), (Some(v),Some(id)) if !self.0.insert((v,id)))
    }
}
#[cfg(unix)]
pub(crate) fn from_metadata(m: &std::fs::Metadata, plan: &DuPlan) -> io::Result<Usage> {
    use std::os::unix::fs::MetadataExt;
    if m.file_type().is_symlink() {
        return Ok(Usage::skipped());
    }
    let bytes = if plan.apparent {
        if m.is_file() {
            m.len()
        } else {
            0
        }
    } else {
        m.blocks()
            .checked_mul(512)
            .ok_or_else(|| io::Error::other("allocated bytes overflow"))?
    };
    Ok(Usage {
        bytes,
        volume: Some(m.dev()),
        hard_link: (!m.is_dir() && m.nlink() > 1).then_some(m.ino().into()),
        directory: m.is_dir(),
        skip: false,
    })
}
#[cfg(windows)]
pub(crate) fn from_file(file: &std::fs::File, plan: &DuPlan) -> io::Result<Usage> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileCompressionInfo, FileIdInfo, FileStandardInfo, GetFileInformationByHandleEx,
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE,
        FILE_COMPRESSION_INFO, FILE_ID_INFO, FILE_STANDARD_INFO,
    };
    let m = file.metadata()?;
    let attr = m.file_attributes();
    if attr & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(Usage::skipped());
    }
    let mut stdinfo = FILE_STANDARD_INFO::default();
    // SAFETY: each query uses its matching information class and typed output
    // size, with the source handle owned and live through the call.
    macro_rules! query {
        ($kind:expr,$buf:ident) => {{
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    $kind,
                    std::ptr::from_mut(&mut $buf).cast(),
                    std::mem::size_of_val(&$buf) as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
        }};
    }
    query!(FileStandardInfo, stdinfo);
    let bytes = if plan.apparent {
        if m.is_file() {
            m.len()
        } else {
            0
        }
    } else {
        let allocated = if !m.is_dir()
            && attr & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE) != 0
        {
            let mut compressed = FILE_COMPRESSION_INFO::default();
            query!(FileCompressionInfo, compressed);
            compressed.CompressedFileSize
        } else {
            stdinfo.AllocationSize
        };
        u64::try_from(allocated).map_err(|_| io::Error::other("invalid filesystem allocation"))?
    };
    let multi = !m.is_dir() && stdinfo.NumberOfLinks > 1 && !plan.count_links;
    let (volume, hard_link) = if multi || plan.one_device {
        let mut id = FILE_ID_INFO::default();
        query!(FileIdInfo, id);
        (
            Some(id.VolumeSerialNumber),
            multi.then(|| u128::from_le_bytes(id.FileId.Identifier)),
        )
    } else {
        (None, None)
    };
    Ok(Usage {
        bytes,
        volume,
        hard_link,
        directory: m.is_dir(),
        skip: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan(a: &[&str]) -> DuPlan {
        parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }
    #[test]
    fn du_options_consume_depth_not_path() {
        let p = plan(&["-m", "-d", "1", "-x", "--", "-f"]);
        assert_eq!(p.targets, ["-f"]);
        assert_eq!(p.units, 1 << 20);
        assert!(p.one_device && p.visible(1) && !p.visible(2));
        assert!(!p.apparent);
        assert!(parse(&["-d-1".into()]).is_err());
        assert!(parse(&["-sd2".into()]).is_err());
        assert_eq!(plan(&["-h"]).format_size(9296), "9.1K");
    }
    #[test]
    fn du_cross_volume_and_hardlinks_are_accounted_separately() {
        let mut seen = Seen::default();
        let p = plan(&["-x"]);
        let entry = Usage {
            bytes: 10,
            volume: Some(2),
            hard_link: Some(9),
            directory: false,
            skip: false,
        };
        assert!(!seen.admit(entry, Some(1), &p));
        assert!(seen.admit(entry, Some(2), &p));
        assert!(!seen.admit(entry, Some(2), &p));
        assert!(seen.admit(
            Usage {
                volume: Some(1),
                ..entry
            },
            Some(1),
            &p
        ));
    }
}
