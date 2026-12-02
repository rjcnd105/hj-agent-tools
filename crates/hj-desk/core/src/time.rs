//! UTC timestamps shared by read models and provider boundaries.

/// Seconds since the epoch from an ISO 8601 time as Jira, Bitbucket, GitHub
/// and Slack write it: `2026-11-30T10:20:30.000+0900`,
/// `2026-11-24T01:36:13.977170+00:00`, `2026-12-01T17:14:29Z`. No zone means UTC.
pub fn epoch_seconds(text: &str) -> Option<i64> {
    let text = text.trim();
    let num = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok())?
    };
    let bytes = text.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b' ') || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        rest = &fraction[digits..];
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let zone = rest[1..].replace(':', "");
            if zone.len() != 4 || !zone.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            sign * (zone[..2].parse::<i64>().ok()? * 3600 + zone[2..].parse::<i64>().ok()? * 60)
        }
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// `2026-11-18T00:00:00+00:00` for a time in seconds since the epoch.
pub fn iso_utc(epoch: i64) -> String {
    let (days, secs) = (epoch.div_euclid(86_400), epoch.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}+00:00", secs / 3600, secs % 3600 / 60, secs % 60)
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

// Howard Hinnant's civil calendar algorithms.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_provider_format() {
        // 2026-11-30T01:20:30Z
        let utc = 1_796_001_630;
        assert_eq!(epoch_seconds("2026-11-30T01:20:30Z"), Some(utc));
        assert_eq!(epoch_seconds("2026-11-30T10:20:30.000+0900"), Some(utc));
        assert_eq!(epoch_seconds("2026-11-29T19:20:30.146-0600"), Some(utc));
        assert_eq!(epoch_seconds("2026-11-30T01:20:30.977170+00:00"), Some(utc));
        assert_eq!(epoch_seconds("1970-01-01T00:00:00"), Some(0));
        assert_eq!(epoch_seconds("2024-02-29T00:00:00Z"), Some(1_709_164_800));
        assert_eq!(epoch_seconds("2026-11-30"), None);
        assert_eq!(epoch_seconds("2026-13-30T00:00:00Z"), None);
        assert_eq!(epoch_seconds("2026-11-30T01:20:30+9"), None);
    }

    #[test]
    fn formats_back_to_utc() {
        assert_eq!(iso_utc(1_796_001_630), "2026-11-30T01:20:30+00:00");
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00+00:00");
        for t in [0, 951_782_400, 1_709_164_800, 1_796_001_630, 4_102_444_800] {
            assert_eq!(epoch_seconds(&iso_utc(t)), Some(t));
        }
    }
}
