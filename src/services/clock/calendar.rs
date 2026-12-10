//! Unix times as the text clients expect for a time stamp.

use heapless::String;

/// The length of `YYYY-MM-DDTHH:MM:SSZ`.
pub const TIMESTAMP_LEN: usize = 20;

/// Formats `unix_seconds` as an ISO 8601 time in UTC, such as `2026-05-01T12:34:56Z`.
/// `None` beyond the year 9999.
pub fn utc_timestamp(unix_seconds: u64) -> Option<String<TIMESTAMP_LEN>> {
    use core::fmt::Write as _;

    let (year, month, day) = civil_date(unix_seconds / 86_400);
    if year > 9999 {
        return None;
    }
    let seconds = unix_seconds % 86_400;
    let mut text = String::new();
    // Cannot overflow: every part has a fixed width.
    let _ = write!(
        text,
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    Some(text)
}

/// The proleptic Gregorian date of a day counted from 1970-01-01.
///
/// After Howard Hinnant's `civil_from_days`: years start in March, so that the leap day is the last
/// day of a year.
fn civil_date(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(unix_seconds: u64) -> std::string::String {
        utc_timestamp(unix_seconds).unwrap().as_str().into()
    }

    #[test]
    fn formats_the_epoch_and_known_moments() {
        assert_eq!(text(0), "1970-01-01T00:00:00Z");
        assert_eq!(text(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(text(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(text(1_777_639_496), "2026-05-01T12:44:56Z");
    }

    #[test]
    fn handles_leap_days_and_year_ends() {
        assert_eq!(text(1_709_164_799), "2024-02-28T23:59:59Z");
        assert_eq!(text(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(text(1_709_251_200), "2024-03-01T00:00:00Z");
        assert_eq!(text(4_102_444_799), "2099-12-31T23:59:59Z");
        // 2100 is no leap year.
        assert_eq!(text(4_107_456_000), "2100-02-28T00:00:00Z");
        assert_eq!(text(4_107_542_400), "2100-03-01T00:00:00Z");
    }

    #[test]
    fn stops_where_four_digits_do_not_suffice() {
        assert_eq!(text(253_402_300_799), "9999-12-31T23:59:59Z");
        assert_eq!(utc_timestamp(253_402_300_800), None);
        assert_eq!(utc_timestamp(u64::MAX), None);
    }

    #[test]
    fn the_text_has_a_fixed_length() {
        for seconds in [0, 59, 1_700_000_000, 253_402_300_799] {
            assert_eq!(utc_timestamp(seconds).unwrap().len(), TIMESTAMP_LEN);
        }
    }
}
