//! Time (jiff). Database timestamps (`timestamptz`) are read and bound
//! through `jiff_sqlx::Timestamp` (sqlx has no jiff feature); `Ts` and `ts`
//! keep that wrapper at the query edge.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

pub use jiff_sqlx::Timestamp as Ts;
use jiff_sqlx::ToSqlx;

/// A jiff timestamp as a database value.
pub fn ts(t: Timestamp) -> Ts {
    t.to_sqlx()
}

/// `days` whole days from now (24-hour days: expiries are durations).
pub fn days_from_now(days: i64) -> Timestamp {
    Timestamp::now() + SignedDuration::from_hours(days * 24)
}

/// A UTC calendar date (`2026-12-18`) for admin lists. People have no time
/// zone setting: nothing else on the site shows dates.
pub fn day(t: Timestamp) -> String {
    t.to_zoned_datetime(TimeZone::UTC).strftime("%Y-%m-%d").to_string()
}

/// A UTC time of day (`14:20 UTC`), for rests that end within hours.
pub fn time(t: Timestamp) -> String {
    t.to_zoned_datetime(TimeZone::UTC).strftime("%H:%M UTC").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_is_utc() {
        let t: Timestamp = "2026-12-18T23:30:00-02:00".parse().unwrap();
        assert_eq!(day(t), "2026-12-19");
    }
}
