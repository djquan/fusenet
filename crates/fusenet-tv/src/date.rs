/// A calendar date, in the proleptic Gregorian calendar, with no time of day or zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AirDate {
    year: u16,
    month: u8,
    day: u8,
}

impl AirDate {
    /// The date, or `None` when the month or the day does not exist in that year.
    pub fn new(_year: u16, _month: u8, _day: u8) -> Option<AirDate> {
        None
    }

    /// Reads `YYYY-MM-DD`.
    pub fn parse_iso(_text: &str) -> Option<AirDate> {
        None
    }

    /// The year.
    pub fn year(self) -> u16 {
        self.year
    }

    /// The month, 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, 1 to 31.
    pub fn day(self) -> u8 {
        self.day
    }

    /// Unix seconds of the start of this date in UTC.
    pub fn unix(self) -> i64 {
        0
    }
}

/// Reads an RFC 3339 time, such as `2005-03-26T19:35:00+00:00`, into unix seconds.
pub fn parse_rfc3339(_text: &str) -> Option<i64> {
    None
}
