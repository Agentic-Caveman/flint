//! Raw OS local-time queries, confined here like every other raw OS call
//! site. Unlike the process supervisors in this directory these calls own no
//! kernel objects: each fills a stack value and returns it by value.

/// The host timezone's biases and transition-day rules for one year, exactly
/// as the OS reports them. Offsets are raw minute biases; the caller does the
/// calendar arithmetic.
#[cfg(windows)]
pub(crate) struct RawTimeZoneRules {
    pub bias_minutes: i64,
    pub standard_bias_minutes: i64,
    pub daylight_bias_minutes: i64,
    pub standard_date: windows_sys::Win32::Foundation::SYSTEMTIME,
    pub daylight_date: windows_sys::Win32::Foundation::SYSTEMTIME,
}

#[cfg(windows)]
pub(crate) fn raw_time_zone_rules(year: u16) -> Option<RawTimeZoneRules> {
    use std::mem::MaybeUninit;
    use windows_sys::Win32::System::Time::{GetTimeZoneInformationForYear, TIME_ZONE_INFORMATION};

    let mut zone = MaybeUninit::<TIME_ZONE_INFORMATION>::uninit();
    // Ownership invariant: the call only fills `zone` or reports failure; no
    // handle or allocation outlives it.
    if unsafe { GetTimeZoneInformationForYear(year, std::ptr::null(), zone.as_mut_ptr()) } == 0 {
        return None;
    }
    // Ownership invariant: the call reported success, so `zone` is initialized.
    let zone = unsafe { zone.assume_init() };
    Some(RawTimeZoneRules {
        bias_minutes: zone.Bias as i64,
        standard_bias_minutes: zone.StandardBias as i64,
        daylight_bias_minutes: zone.DaylightBias as i64,
        standard_date: zone.StandardDate,
        daylight_date: zone.DaylightDate,
    })
}

/// Resolve a local wall-clock reading to a unix epoch second through libc
/// `mktime` (the platform's own rule set; isdst -1 lets it pick the offset).
/// Returns `None` only when `mktime` reports the error sentinel `-1`; the
/// caller distinguishes the legitimate pre-epoch second.
#[cfg(unix)]
pub(crate) fn mktime_local(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
) -> Option<i64> {
    // Ownership invariant: `tm` is a fully initialized stack value with no
    // pointers, and nothing outlives the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = (year - 1900) as libc::c_int;
    tm.tm_mon = (month - 1) as libc::c_int;
    tm.tm_mday = day as libc::c_int;
    tm.tm_hour = hour as libc::c_int;
    tm.tm_min = minute as libc::c_int;
    tm.tm_sec = second as libc::c_int;
    tm.tm_isdst = -1;
    // Ownership invariant: the call reads `tm` and returns a scalar.
    let resolved = unsafe { libc::mktime(&mut tm) };
    if resolved == -1 {
        return None;
    }
    Some(resolved as i64)
}
