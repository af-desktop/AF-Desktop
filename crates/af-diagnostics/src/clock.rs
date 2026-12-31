//! 基于 Win32 系统时钟的本地/UTC 时间戳与日期工具，避免引入第三方日期库。

use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LocalDate {
    pub year: u16,
    pub month: u16,
    pub day: u16,
}

pub(crate) struct LocalStamp {
    pub date: LocalDate,
    pub rfc3339: String,
}

pub(crate) fn now_unix_secs() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        Err(err) => i64::try_from(err.duration().as_secs())
            .unwrap_or(i64::MAX)
            .saturating_neg(),
    }
}

pub(crate) fn now_unix_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
        Err(err) => i64::try_from(err.duration().as_millis())
            .unwrap_or(i64::MAX)
            .saturating_neg(),
    }
}

#[allow(clippy::too_many_arguments)]
fn format_rfc3339(
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
    offset_minutes: i32,
) -> String {
    if offset_minutes == 0 {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    } else {
        let sign = if offset_minutes > 0 { '+' } else { '-' };
        let abs_minutes = offset_minutes.unsigned_abs();
        let off_hour = abs_minutes / 60;
        let off_min = abs_minutes % 60;
        format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}{sign}{off_hour:02}:{off_min:02}"
        )
    }
}

#[cfg(windows)]
mod platform {
    use std::time::{SystemTime, UNIX_EPOCH};

    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    use windows::Win32::System::Time::{
        FileTimeToSystemTime, GetTimeZoneInformation, SystemTimeToTzSpecificLocalTime,
        TIME_ZONE_INFORMATION,
    };

    use super::{LocalDate, LocalStamp, format_rfc3339};

    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
    /// Windows FILETIME 纪元 (1601-01-01) 至 Unix 纪元 (1970-01-01) 的 100ns 偏移。
    const WINDOWS_TO_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;

    pub(super) fn now_local() -> LocalStamp {
        // SAFETY: `GetLocalTime` 无前置内存或指针要求，按值返回当前系统本地时间。
        let st = unsafe { GetLocalTime() };
        let mut tz = TIME_ZONE_INFORMATION::default();
        // SAFETY: `tz` 为栈上已初始化的 `TIME_ZONE_INFORMATION`，写入指针有效且独占。
        let tz_id = unsafe { GetTimeZoneInformation(&mut tz) };
        let bias = match tz_id {
            TIME_ZONE_ID_DAYLIGHT => tz.Bias.saturating_add(tz.DaylightBias),
            TIME_ZONE_ID_STANDARD => tz.Bias.saturating_add(tz.StandardBias),
            _ => tz.Bias,
        };
        // Windows `Bias` 定义为 `UTC = local + Bias`，故本地相对 UTC 偏移为 `-Bias` 分钟。
        let offset_minutes = bias.saturating_neg();
        let rfc3339 = format_rfc3339(
            st.wYear,
            st.wMonth,
            st.wDay,
            st.wHour,
            st.wMinute,
            st.wSecond,
            st.wMilliseconds,
            offset_minutes,
        );
        LocalStamp {
            date: LocalDate {
                year: st.wYear,
                month: st.wMonth,
                day: st.wDay,
            },
            rfc3339,
        }
    }

    pub(super) fn now_utc_rfc3339() -> String {
        // SAFETY: `GetSystemTime` 无前置内存或指针要求，按值返回当前系统 UTC 时间。
        let st = unsafe { GetSystemTime() };
        format_rfc3339(
            st.wYear,
            st.wMonth,
            st.wDay,
            st.wHour,
            st.wMinute,
            st.wSecond,
            st.wMilliseconds,
            0,
        )
    }

    pub(super) fn system_time_local_date(time: SystemTime) -> Option<LocalDate> {
        let since_unix = time.duration_since(UNIX_EPOCH).ok()?;
        let unix_100ns = since_unix
            .as_secs()
            .checked_mul(10_000_000)?
            .checked_add(u64::from(since_unix.subsec_nanos() / 100))?;
        let ft_ticks = unix_100ns.checked_add(WINDOWS_TO_UNIX_EPOCH_100NS)?;
        let ft = FILETIME {
            dwLowDateTime: ft_ticks as u32,
            dwHighDateTime: (ft_ticks >> 32) as u32,
        };
        let mut utc_st = SYSTEMTIME::default();
        // SAFETY: `ft` 与 `utc_st` 均为栈上有效变量，指针有效且对齐。
        unsafe { FileTimeToSystemTime(&ft, &mut utc_st) }.ok()?;
        let mut local_st = SYSTEMTIME::default();
        // SAFETY: `utc_st` 与 `local_st` 均为栈上有效变量，`None` 表示采用当前系统活动时区。
        unsafe { SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut local_st) }.ok()?;
        Some(LocalDate {
            year: local_st.wYear,
            month: local_st.wMonth,
            day: local_st.wDay,
        })
    }
}

#[cfg(not(windows))]
mod platform {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{LocalDate, LocalStamp, format_rfc3339};

    fn unix_to_utc_parts(time: SystemTime) -> Option<(u16, u16, u16, u16, u16, u16, u16)> {
        let duration = time.duration_since(UNIX_EPOCH).ok()?;
        let secs = i64::try_from(duration.as_secs()).ok()?;
        let millis = (duration.subsec_millis()) as u16;
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400) as u32;
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = y + i64::from(m <= 2);
        let hour = (sod / 3600) as u16;
        let minute = ((sod % 3600) / 60) as u16;
        let second = (sod % 60) as u16;
        Some((
            year as u16,
            m as u16,
            d as u16,
            hour,
            minute,
            second,
            millis,
        ))
    }

    pub(super) fn now_local() -> LocalStamp {
        let (year, month, day, hour, minute, second, millis) =
            unix_to_utc_parts(SystemTime::now()).unwrap_or((1970, 1, 1, 0, 0, 0, 0));
        LocalStamp {
            date: LocalDate { year, month, day },
            rfc3339: format_rfc3339(year, month, day, hour, minute, second, millis, 0),
        }
    }

    pub(super) fn now_utc_rfc3339() -> String {
        now_local().rfc3339
    }

    pub(super) fn system_time_local_date(time: SystemTime) -> Option<LocalDate> {
        let (year, month, day, ..) = unix_to_utc_parts(time)?;
        Some(LocalDate { year, month, day })
    }
}

pub(crate) fn now_local() -> LocalStamp {
    platform::now_local()
}

pub(crate) fn now_utc_rfc3339() -> String {
    platform::now_utc_rfc3339()
}

pub(crate) fn system_time_local_date(time: SystemTime) -> Option<LocalDate> {
    platform::system_time_local_date(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_rfc3339_handles_offsets_and_millisecond_padding() {
        assert_eq!(
            format_rfc3339(2026, 4, 5, 9, 8, 7, 6, 0),
            "2026-04-05T09:08:07.006Z"
        );
        assert_eq!(
            format_rfc3339(2026, 12, 31, 23, 59, 58, 42, 480),
            "2026-12-31T23:59:58.042+08:00"
        );
        assert_eq!(
            format_rfc3339(2026, 1, 2, 3, 4, 5, 999, -330),
            "2026-01-02T03:04:05.999-05:30"
        );
    }

    #[test]
    fn system_time_local_date_matches_now_local() {
        let before = now_local().date;
        let converted = system_time_local_date(SystemTime::now()).expect("convert now");
        let after = now_local().date;
        assert!(
            converted == before || converted == after,
            "converted {converted:?} did not match local date window [{before:?}, {after:?}]"
        );
    }

    #[test]
    fn now_utc_and_local_stamps_are_valid_safe_tokens() {
        let local = now_local();
        let utc = now_utc_rfc3339();
        assert!(utc.ends_with('Z'));
        for stamp in [&local.rfc3339, &utc] {
            assert!(stamp.len() <= 80);
            assert!(
                stamp
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-.:+{}".contains(&byte)),
                "timestamp not safe_token compatible: {stamp}"
            );
        }
    }
}
