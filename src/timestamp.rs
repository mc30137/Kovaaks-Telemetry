//! Shared integer timestamp parsing for official perf files and session reports.

/// Howard Hinnant's days_from_civil, relative to 1970-01-01.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let march_month = (i64::from(month) + 9) % 12;
    let doy = (153 * march_month + 2) / 5 + i64::from(day) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn is_valid_ymd(year: i64, month: u32, day: u32) -> bool {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return false,
    };
    (1..=last).contains(&day)
}

#[derive(Clone, Copy)]
enum Source {
    Perf,
    Report,
}

fn digits(s: &str) -> Option<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn hour_minute(s: &str) -> Option<i64> {
    let (hh, mm) = s.split_once(':')?;
    if hh.len() != 2 || mm.len() != 2 {
        return None;
    }
    let h = digits(hh)?;
    let m = digits(mm)?;
    (h <= 23 && m <= 59).then(|| i64::from(h * 3600 + m * 60))
}

fn offset_seconds(zone: &str, source: Source) -> Option<i64> {
    match zone {
        "" | "Z" | "z" => Some(0),
        _ => match source {
            Source::Perf => matches!(
                zone,
                "+00:00" | "-00:00" | "+0000" | "-0000" | "+00" | "-00"
            )
            .then_some(0),
            Source::Report => {
                let (sign, offset) = zone.split_at_checked(1)?;
                match sign {
                    "+" => hour_minute(offset),
                    "-" => Some(-hour_minute(offset)?),
                    _ => None,
                }
            }
        },
    }
}

fn fraction_ms(tail: &str) -> Option<(i64, &str)> {
    let Some(frac) = tail.strip_prefix('.') else {
        return Some((0, tail));
    };
    let len = frac.bytes().take_while(u8::is_ascii_digit).count();
    if len == 0 {
        return None;
    }
    let (digits, zone) = frac.split_at(len);
    let ms = digits
        .bytes()
        .zip([100, 10, 1])
        .map(|(b, weight)| i64::from(b - b'0') * weight)
        .sum();
    Some((ms, zone))
}

fn parse_iso(s: &str, source: Source) -> Option<u64> {
    let (prefix, tail) = s.split_at_checked(16)?;
    if !prefix.is_ascii() || !matches!(prefix.as_bytes()[10], b'T' | b' ') {
        return None;
    }
    let (date, clock) = prefix.split_at(10);
    if date.as_bytes()[4] != b'-' || date.as_bytes()[7] != b'-' {
        return None;
    }
    let year = i64::from(digits(&date[..4])?);
    let month = digits(&date[5..7])?;
    let day = digits(&date[8..])?;
    // Apply the epoch bound after the offset; local 1969 may already be UTC 1970.
    if !is_valid_ymd(year, month, day) {
        return None;
    }
    let time = hour_minute(&clock[1..])?;
    let (second, ms, zone) = if let Some(rest) = tail.strip_prefix(':') {
        let (ss, rest) = rest.split_at_checked(2)?;
        let second = digits(ss)?;
        if second > 59 {
            return None;
        }
        let (ms, zone) = fraction_ms(rest)?;
        (i64::from(second), ms, zone)
    } else if matches!(source, Source::Report) {
        (0, 0, tail)
    } else {
        return None;
    };
    let local = days_from_civil(year, month, day) * 86_400 + time + second;
    let utc = local - offset_seconds(zone, source)?;
    u64::try_from(utc * 1000 + ms).ok()
}

pub(crate) fn parse_perf_utc_ms(s: &str) -> Option<u64> {
    parse_iso(s.trim_end(), Source::Perf)
}

pub(crate) fn parse_report_epoch_ms(ts: &str) -> Option<u64> {
    let s = ts.trim();
    let numeric = s.strip_suffix(['Z', 'z']).unwrap_or(s);
    if numeric.bytes().all(|b| b.is_ascii_digit()) {
        let value: u64 = numeric.parse().ok()?;
        return Some(if value < 100_000_000_000 {
            value * 1000
        } else {
            value
        });
    }
    parse_iso(s, Source::Report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gregorian_month_lengths() {
        assert!(!is_valid_ymd(1900, 2, 29));
        assert!(is_valid_ymd(2000, 2, 29));
        assert!(!is_valid_ymd(2024, 2, 30));
    }

    #[test]
    fn utc_rollover_at_century_leap_day_and_epoch() {
        for (local, utc) in [
            ("2000-03-01T00:15:00+00:30", "2000-02-29T23:45:00Z"),
            ("2100-02-28T23:45:00-00:30", "2100-03-01T00:15:00Z"),
            ("1999-12-31T23:59:59.9999-01:00", "2000-01-01T00:59:59.999Z"),
            ("1969-12-31T23:00:00-01:00", "1970-01-01T00:00:00Z"),
        ] {
            let expected = parse_perf_utc_ms(utc).unwrap();
            assert_eq!(parse_report_epoch_ms(local), Some(expected), "{local}");
            assert_eq!(parse_perf_utc_ms(local), None, "{local}");
        }
        for bad in [
            "2100-02-29T00:00:00Z",
            "1970-01-01T00:59:59.999-00:00+01:00",
            "1970-01-01T00:59:59.999+01:00",
            "-1",
            "-1Z",
        ] {
            assert_eq!(parse_report_epoch_ms(bad), None, "{bad}");
            assert_eq!(parse_perf_utc_ms(bad), None, "{bad}");
        }
    }
}
