//! Local clock formatting for provider timestamps.

pub use hj_desk_core::time::{epoch_seconds, iso_utc, now};

/// `14:05:09` on this machine's clock, for a line that happened today.
pub fn local_clock(epoch: i64) -> String {
    stamp(epoch, &jiff::tz::TimeZone::system(), "%H:%M:%S")
}

/// `12-02 14:05` on this machine's clock, for a line that can be days old.
pub fn local_day_clock(epoch: i64) -> String {
    stamp(epoch, &jiff::tz::TimeZone::system(), "%m-%d %H:%M")
}

fn stamp(epoch: i64, zone: &jiff::tz::TimeZone, format: &str) -> String {
    jiff::Timestamp::from_second(epoch).map(|at| at.to_zoned_datetime(zone.clone()).strftime(format).to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_reads_in_the_given_zone() {
        // 2026-11-30T01:20:30Z is 10:20:30 in Seoul.
        let seoul = jiff::tz::TimeZone::fixed(jiff::tz::offset(9));
        assert_eq!(stamp(1_796_001_630, &seoul, "%H:%M:%S"), "10:20:30");
        assert_eq!(stamp(1_796_001_630, &seoul, "%m-%d %H:%M"), "11-30 10:20");
        assert_eq!(local_clock(1_796_001_630).len(), 8);
    }
}
