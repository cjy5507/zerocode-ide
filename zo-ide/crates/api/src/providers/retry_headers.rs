//! What a refused answer's headers say about trying again, read the way the
//! official `anthropic` SDK (v0.2.0, `src/dispatch/retries.rs`) reads them.
//!
//! `x-should-retry` outranks the status code's verdict either way. The wait is
//! `retry-after-ms`, else `retry-after` as seconds — whole or fractional — else
//! `retry-after` as an RFC 7231 IMF-fixdate. Unlike the SDK, a long wait is
//! kept rather than swapped for the client's own backoff: a hint past the
//! retry ladder's reach is what tells the ladder to stop and hand the wall up
//! (`AnthropicClient::wall_beyond_reach`).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;

/// The longest wait a hint is taken at. A year is past every real wall (the
/// longest plan window is a week) and keeps every sum on the hint — a
/// deadline on the wall clock, milliseconds in a `u64` — far from overflow.
const LONGEST_HINT: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// The server's own verdict on retrying, when it gave one: `x-should-retry`
/// is `true` or `false`, in any case.
pub(crate) fn should_retry(headers: &HeaderMap) -> Option<bool> {
    let value = headers.get("x-should-retry")?.to_str().ok()?.trim();
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// How long the server asks the client to wait, measured from `now`. A value
/// that reads as none of the three forms is no hint, and the next form is
/// tried; a date already past is a wait of zero.
pub(crate) fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok()).map(str::trim);
    if let Some(wait) = header("retry-after-ms").and_then(|millis| wait_of(millis, 1000.0)) {
        return Some(wait);
    }
    let value = header("retry-after")?;
    wait_of(value, 1.0).or_else(|| {
        let at = UNIX_EPOCH + Duration::from_secs(imf_fixdate_seconds(value)?);
        Some(at.duration_since(now).unwrap_or(Duration::ZERO).min(LONGEST_HINT))
    })
}

/// `count` units, `per_second` of which make a second: `"2"`, `"0.25"`,
/// `"1500"`. A negative count or NaN is no wait; one too large for a
/// [`Duration`] is the longest hint.
fn wait_of(count: &str, per_second: f64) -> Option<Duration> {
    let count = count.parse::<f64>().ok().filter(|count| *count >= 0.0)?;
    Some(Duration::try_from_secs_f64(count / per_second).map_or(LONGEST_HINT, |wait| wait.min(LONGEST_HINT)))
}

/// Seconds since the Unix epoch of an IMF-fixdate, `Sun, 06 Nov 1994 08:49:37
/// GMT` — the date form RFC 7231 has a server send. A date before the epoch
/// reads as the epoch: already past.
fn imf_fixdate_seconds(value: &str) -> Option<u64> {
    const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (weekday, date) = value.split_once(", ")?;
    let [day, month, year, clock, "GMT"] = date.split(' ').collect::<Vec<_>>()[..] else {
        return None;
    };
    let [hour, minute, second] = clock.split(':').collect::<Vec<_>>()[..] else {
        return None;
    };
    let month = (1_i64..).zip(MONTHS).find_map(|(number, name)| (name == month).then_some(number))?;
    let (year, day) = (digits(year, 4)?, digits(day, 2)?);
    let (hour, minute, second) = (digits(hour, 2)?, digits(minute, 2)?, digits(second, 2)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last_day = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    // A leap second (`:60`) is a date RFC 7231 allows.
    let valid = WEEKDAYS.contains(&weekday)
        && (1..=last_day).contains(&day)
        && hour < 24
        && minute < 60
        && second <= 60;
    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second;
    valid.then(|| u64::try_from(seconds).unwrap_or(0))
}

/// `text` as a number of exactly `width` ASCII digits.
fn digits(text: &str, width: usize) -> Option<i64> {
    (text.len() == width && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// Days from 1970-01-01 to the civil date `year-month-day`, negative before
/// it: Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::{days_from_civil, retry_after, should_retry, LONGEST_HINT};
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// The clock every test reads the hints against: RFC 7231's own example
    /// date, `Sun, 06 Nov 1994 08:49:37 GMT`.
    const NOW: u64 = 784_111_777;

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(NOW)
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (HeaderName::from_static(name), HeaderValue::from_str(value).expect("header value")))
            .collect()
    }

    fn wait(pairs: &[(&'static str, &str)]) -> Option<Duration> {
        retry_after(&headers(pairs), now())
    }

    #[test]
    fn x_should_retry_is_read_in_any_case_and_nothing_else() {
        assert_eq!(should_retry(&headers(&[("x-should-retry", "true")])), Some(true));
        assert_eq!(should_retry(&headers(&[("x-should-retry", " TRUE ")])), Some(true));
        assert_eq!(should_retry(&headers(&[("x-should-retry", "false")])), Some(false));
        assert_eq!(should_retry(&headers(&[("x-should-retry", "False")])), Some(false));
        assert_eq!(should_retry(&headers(&[("x-should-retry", "1")])), None);
        assert_eq!(should_retry(&headers(&[])), None);
    }

    #[test]
    fn retry_after_ms_outranks_retry_after() {
        assert_eq!(
            wait(&[("retry-after-ms", "250"), ("retry-after", "30")]),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            wait(&[("retry-after-ms", "0"), ("retry-after", "30")]),
            Some(Duration::ZERO),
            "a zero is a wait of zero, not a missing hint"
        );
        assert_eq!(wait(&[("retry-after-ms", "1.5")]), Some(Duration::from_micros(1_500)));
    }

    #[test]
    fn a_retry_after_ms_that_is_not_a_wait_falls_back_to_retry_after() {
        for broken in ["soon", "-5", "NaN", ""] {
            assert_eq!(
                wait(&[("retry-after-ms", broken), ("retry-after", "2")]),
                Some(Duration::from_secs(2)),
                "retry-after-ms {broken:?}"
            );
        }
    }

    #[test]
    fn retry_after_reads_whole_and_fractional_seconds() {
        assert_eq!(wait(&[("retry-after", "2")]), Some(Duration::from_secs(2)));
        assert_eq!(wait(&[("retry-after", "0.25")]), Some(Duration::from_millis(250)));
        assert_eq!(wait(&[("retry-after", "0")]), Some(Duration::ZERO));
        assert_eq!(wait(&[("retry-after", "154912")]), Some(Duration::from_secs(154_912)));
    }

    #[test]
    fn retry_after_reads_an_http_date_from_now() {
        assert_eq!(
            wait(&[("retry-after", "Sun, 06 Nov 1994 08:50:07 GMT")]),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            wait(&[("retry-after", "Mon, 07 Nov 1994 08:49:37 GMT")]),
            Some(Duration::from_secs(86_400)),
            "across a day"
        );
        assert_eq!(
            wait(&[("retry-after", "Sun, 06 Nov 1994 08:49:00 GMT")]),
            Some(Duration::ZERO),
            "a date already past is a wait of zero"
        );
        assert_eq!(
            wait(&[("retry-after", "Thu, 01 Jan 1970 00:00:00 GMT")]),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn a_retry_after_that_is_no_wait_and_no_date_is_no_hint() {
        for broken in [
            "soon",
            "-1",
            "NaN",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 6 Nov 1994 08:49:37 GMT",
            "Sun, 31 Feb 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:49:37 GMT extra",
            "Xyz, 06 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov +994 08:49:37 GMT",
        ] {
            assert_eq!(wait(&[("retry-after", broken)]), None, "retry-after {broken:?}");
        }
        assert_eq!(wait(&[]), None);
    }

    #[test]
    fn an_absurd_wait_is_held_at_the_longest_hint_not_dropped() {
        assert_eq!(wait(&[("retry-after", "1e400")]), Some(LONGEST_HINT));
        assert_eq!(wait(&[("retry-after-ms", "99999999999999999999")]), Some(LONGEST_HINT));
        assert_eq!(wait(&[("retry-after", "Fri, 31 Dec 9999 23:59:59 GMT")]), Some(LONGEST_HINT));
    }

    #[test]
    fn days_from_civil_counts_leap_days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2024, 2, 29) + 1, days_from_civil(2024, 3, 1));
        assert_eq!(days_from_civil(1969, 12, 31), -1);
    }
}
