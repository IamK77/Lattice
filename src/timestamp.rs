//! Timestamp text that ledgers and side records persist.
//!
//! Both written forms are stored on disk and read back by later versions, so
//! their exact shape is part of the data format:
//!
//! - [`millis`]: UTC with exactly three fractional digits and `Z`, such as
//!   `2026-12-21T08:30:05.120Z`. Event envelopes and startup records use it.
//! - [`rfc3339`]: UTC with `+00:00` and a fraction of zero, three, six, or nine
//!   digits, whichever is the shortest exact one, such as
//!   `2026-12-21T08:30:05.123456+00:00`. A few side records use it.
//!
//! Reading accepts any RFC 3339 offset, so records written by older versions
//! or edited by hand remain readable.

use jiff::fmt::temporal::DateTimePrinter;
use jiff::tz::Offset;
use jiff::Timestamp;

/// The current time in the event-envelope form, see [`millis`].
pub fn now_millis() -> String {
    millis(Timestamp::now())
}

/// `2026-12-21T08:30:05.120Z`: UTC, three fractional digits, truncated.
pub fn millis(time: Timestamp) -> String {
    DateTimePrinter::new()
        .precision(Some(3))
        .timestamp_to_string(&time)
}

/// The current time in the side-record form, see [`rfc3339`].
pub fn now_rfc3339() -> String {
    rfc3339(Timestamp::now())
}

/// `2026-12-21T08:30:05.123456+00:00`: UTC with an explicit offset and the
/// shortest exact fraction among zero, three, six, and nine digits.
pub fn rfc3339(time: Timestamp) -> String {
    let nanos = time.subsec_nanosecond();
    let digits = if nanos == 0 {
        0
    } else if nanos % 1_000_000 == 0 {
        3
    } else if nanos % 1_000 == 0 {
        6
    } else {
        9
    };
    DateTimePrinter::new()
        .precision(Some(digits))
        .timestamp_with_offset_to_string(&time, Offset::UTC)
}

/// Parse an RFC 3339 timestamp with any offset.
pub fn parse(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

/// Epoch milliseconds of an RFC 3339 timestamp with any offset.
pub fn parse_millis(text: &str) -> Option<i64> {
    parse(text).map(Timestamp::as_millisecond)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64, nanosecond: i32) -> Timestamp {
        Timestamp::new(second, nanosecond).unwrap()
    }

    // 2026-12-21T08:30:05Z
    const SECOND: i64 = 1_797_841_805;

    #[test]
    fn millis_always_has_three_digits_and_z() {
        assert_eq!(millis(at(SECOND, 0)), "2026-12-21T08:30:05.000Z");
        assert_eq!(millis(at(SECOND, 120_000_000)), "2026-12-21T08:30:05.120Z");
        // Truncated, not rounded.
        assert_eq!(millis(at(SECOND, 999_999_999)), "2026-12-21T08:30:05.999Z");
        assert_eq!(millis(at(SECOND, 1_000_000)), "2026-12-21T08:30:05.001Z");
    }

    #[test]
    fn rfc3339_uses_the_shortest_exact_fraction_group() {
        assert_eq!(rfc3339(at(SECOND, 0)), "2026-12-21T08:30:05+00:00");
        assert_eq!(
            rfc3339(at(SECOND, 1_000_000)),
            "2026-12-21T08:30:05.001+00:00"
        );
        assert_eq!(
            rfc3339(at(SECOND, 120_000_000)),
            "2026-12-21T08:30:05.120+00:00"
        );
        assert_eq!(
            rfc3339(at(SECOND, 1_000)),
            "2026-12-21T08:30:05.000001+00:00"
        );
        assert_eq!(
            rfc3339(at(SECOND, 123_456_000)),
            "2026-12-21T08:30:05.123456+00:00"
        );
        assert_eq!(
            rfc3339(at(SECOND, 1)),
            "2026-12-21T08:30:05.000000001+00:00"
        );
        assert_eq!(
            rfc3339(at(SECOND, 123_456_789)),
            "2026-12-21T08:30:05.123456789+00:00"
        );
    }

    #[test]
    fn reads_both_written_forms_and_other_offsets() {
        let expected = SECOND * 1_000 + 120;
        for text in [
            "2026-12-21T08:30:05.120Z",
            "2026-12-21T08:30:05.120+00:00",
            "2026-12-21T08:30:05.120000+00:00",
            "2026-12-21T08:30:05.120999999Z",
            "2026-12-21T16:30:05.120+08:00",
            "2026-12-21T03:00:05.120-05:30",
            "2026-12-21t08:30:05.120z",
        ] {
            assert_eq!(parse_millis(text), Some(expected), "{text}");
        }
        assert_eq!(parse_millis("2026-12-21T08:30:05Z"), Some(SECOND * 1_000));
    }

    #[test]
    fn written_forms_round_trip() {
        for nanos in [0, 1, 1_000, 1_000_000, 120_000_000, 999_999_999] {
            let time = at(SECOND, nanos);
            assert_eq!(parse(&rfc3339(time)), Some(time));
            assert_eq!(parse_millis(&millis(time)), Some(time.as_millisecond()));
        }
    }

    #[test]
    fn rejects_text_without_an_offset_or_date() {
        for text in [
            "",
            "2026-12-21",
            "2026-12-21T08:30:05",
            "08:30:05Z",
            "not a time",
        ] {
            assert_eq!(parse_millis(text), None, "{text}");
        }
    }
}
