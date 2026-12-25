//! Calendar time: UTC on the proleptic Gregorian calendar, and the local time
//! of the C library.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Calendar {
    pub year: i64,
    /// 1 to 12
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Calendar {
    /// "20261222_084500", as in the names of recordings and log files.
    pub fn stamp(&self) -> String {
        let c = self;
        format!("{:04}{:02}{:02}_{:02}{:02}{:02}", c.year, c.month, c.day, c.hour, c.minute, c.second)
    }
}

/// Seconds since 1970 now.
pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Days from 1970-01-01 to a date (Howard Hinnant's days_from_civil).
fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

/// `gmtime`
pub fn utc(t: i64) -> Calendar {
    let (z, s) = (t.div_euclid(86400) + 719468, t.rem_euclid(86400) as u32);
    let (era, doe) = (z.div_euclid(146097), z.rem_euclid(146097));
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    Calendar {
        year: era * 400 + yoe + i64::from(month <= 2),
        month,
        day: (doy - (153 * mp + 2) / 5 + 1) as u32,
        hour: s / 3600,
        minute: s / 60 % 60,
        second: s % 60,
    }
}

/// `timegm`: fields outside their range carry over ("month 13" is next January).
/// Any year works, as on Linux; `timegm` of macOS fails before 1901.
pub fn from_utc(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> i64 {
    let m = month - 1;
    days(year + m.div_euclid(12), m.rem_euclid(12) + 1, 1) * 86400
        + (day - 1) * 86400
        + hour * 3600
        + minute * 60
        + second
}

/// `localtime_r`. UTC if the C library cannot convert it.
pub fn local(t: i64) -> Calendar {
    // SAFETY: `tm` is plain data for which all zeros is valid, and both
    // pointers are to live locals of the right type.
    let (tm, ok) = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let secs = t as libc::time_t;
        #[cfg(unix)]
        let ok = !libc::localtime_r(&secs, &mut tm).is_null();
        #[cfg(windows)]
        let ok = libc::localtime_s(&mut tm, &secs) == 0;
        (tm, ok)
    };
    if !ok {
        return utc(t);
    }
    Calendar {
        year: i64::from(tm.tm_year) + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let c = utc(1767225600 + 3723); // os_check: 2026-01-01 01:02:03 UTC
        assert_eq!(c, Calendar { year: 2026, month: 1, day: 1, hour: 1, minute: 2, second: 3 });
        assert_eq!(c.stamp(), "20260101_010203");
        for t in (-90_000_000_000i64..90_000_000_000).step_by(86_399_999) {
            let c = utc(t);
            let f = |v: u32| i64::from(v);
            assert_eq!(from_utc(c.year, f(c.month), f(c.day), f(c.hour), f(c.minute), f(c.second)), t);
        }
        assert_eq!(from_utc(2025, 13, 1, 0, 0, 0), 1767225600);
        assert_eq!(from_utc(2026, 1, 1, 0, 0, -1), 1767225599);
    }

    #[test]
    fn local_is_near_utc() {
        let c = local(1767225600 + 43200);
        assert!(matches!((c.year, c.month, c.day), (2026, 1, 1 | 2)));
    }
}
