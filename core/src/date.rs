//! Date and time as it is stored in photos, videos and file names, and as it is shown to the user.

use jiff::{Timestamp, tz::TimeZone};
use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Zone {
    /// Local time of the camera, the zone is unknown.
    Local,
    Utc,
    /// Local time with a known distance to UTC in minutes.
    Offset(i16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Date {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub zone: Zone,
}

impl Date {
    /// Year, month, day, hour, minute, second as local time. None if there is no such day or time.
    pub fn local(parts: [u32; 6]) -> Option<Date> {
        let [year, month, day, hour, minute, second] = parts;
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => 28 + u32::from(leap),
            _ => return None,
        };
        if !(1..=9999).contains(&year) || !(1..=days).contains(&day) || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        Some(Date {
            year: year as u16,
            month: month as u8,
            day: day as u8,
            hour: hour as u8,
            minute: minute as u8,
            second: second as u8,
            zone: Zone::Local,
        })
    }

    /// Seconds since 1970 in UTC. None outside of the years 1 to 9999.
    pub fn unix(seconds: i64) -> Option<Date> {
        if !(-62_135_596_800..253_402_300_800).contains(&seconds) {
            return None;
        }
        Some(Date { zone: Zone::Utc, ..Time(seconds).date()? })
    }

    /// The time a clock at this place showed. UTC is converted to the time zone of the user.
    pub fn time(&self, home: &TimeZone) -> Time {
        let days = days_since_1970(i64::from(self.year), i64::from(self.month), i64::from(self.day));
        let raw = days * DAY + i64::from(self.hour) * 3600 + i64::from(self.minute) * 60 + i64::from(self.second);
        match self.zone {
            Zone::Utc => {
                let offset = Timestamp::from_second(raw).map_or(0, |t| home.to_offset(t).seconds());
                Time(raw + i64::from(offset))
            }
            Zone::Local | Zone::Offset(_) => Time(raw),
        }
    }
}

/// Reads what Display writes.
impl FromStr for Date {
    type Err = ();

    fn from_str(s: &str) -> Result<Date, ()> {
        let (date, zone) = s.split_at_checked(19).ok_or(())?;
        let number = |from: usize, to: usize| {
            let part = &date.as_bytes()[from..to];
            let digits = part.iter().all(u8::is_ascii_digit);
            digits.then(|| part.iter().fold(0, |v, c| v * 10 + u32::from(c - b'0'))).ok_or(())
        };
        let marks: Vec<u8> = [4, 7, 10, 13, 16].iter().map(|&i| date.as_bytes()[i]).collect();
        if marks != b"--T::" {
            return Err(());
        }
        let parts = [number(0, 4)?, number(5, 7)?, number(8, 10)?, number(11, 13)?, number(14, 16)?, number(17, 19)?];
        let zone = match zone.as_bytes() {
            [] => Zone::Local,
            b"Z" => Zone::Utc,
            &[sign @ (b'+' | b'-'), a @ b'0'..=b'2', b @ b'0'..=b'9', b':', c @ b'0'..=b'5', d @ b'0'..=b'9'] => {
                let digit = |c: u8| i16::from(c - b'0');
                let minutes = (digit(a) * 10 + digit(b)) * 60 + digit(c) * 10 + digit(d);
                Zone::Offset(if sign == b'-' { -minutes } else { minutes })
            }
            _ => return Err(()),
        };
        Ok(Date { zone, ..Date::local(parts).ok_or(())? })
    }
}

/// Seconds of one day.
pub const DAY: i64 = 86_400;

/// Local time as shown on the device, in seconds since 1970 on that clock. Made for comparing and calculating.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(pub i64);

impl Time {
    pub fn now(home: &TimeZone) -> Time {
        let now = Timestamp::now();
        Time(now.as_second() + i64::from(home.to_offset(now).seconds()))
    }

    /// Days since 1970.
    pub fn day(self) -> i64 {
        self.0.div_euclid(DAY)
    }

    /// Year, month and day.
    pub fn calendar(self) -> (i64, u32, u32) {
        // Counted from 1 March of the year 0, so that the leap day is the last day of a year.
        let days = self.day() + 719_468;
        let of_era = days.rem_euclid(146_097);
        let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year + year / 4 - year / 100);
        let month = (5 * of_year + 2) / 153;
        let day = of_year - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        (year + days.div_euclid(146_097) * 400 + i64::from(month <= 2), month as u32, day as u32)
    }

    pub fn year(self) -> i64 {
        self.calendar().0
    }

    /// None outside of the years 1 to 9999.
    pub fn date(self) -> Option<Date> {
        let (year, month, day) = self.calendar();
        let time = self.0.rem_euclid(DAY) as u32;
        Date::local([u32::try_from(year).ok()?, month, day, time / 3600, time / 60 % 60, time % 60])
    }
}

fn days_since_1970(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    year * 365 + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + of_year - 719_468
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)?;
        match self.zone {
            Zone::Local => Ok(()),
            Zone::Utc => f.write_str("Z"),
            Zone::Offset(m) => {
                let sign = if m < 0 { '-' } else { '+' };
                write!(f, "{sign}{:02}:{:02}", m.unsigned_abs() / 60, m.unsigned_abs() % 60)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_days_and_times() {
        assert_eq!(Date::local([2024, 2, 29, 23, 59, 59]).unwrap().to_string(), "2024-02-29T23:59:59");
        for bad in [
            [2023, 2, 29, 0, 0, 0],
            [1900, 2, 29, 0, 0, 0],
            [0, 1, 1, 0, 0, 0],
            [2024, 13, 1, 0, 0, 0],
            [2024, 0, 1, 0, 0, 0],
            [2024, 4, 31, 0, 0, 0],
            [2024, 4, 0, 0, 0, 0],
            [2024, 4, 1, 24, 0, 0],
            [2024, 4, 1, 0, 60, 0],
            [2024, 4, 1, 0, 0, 60],
        ] {
            assert_eq!(Date::local(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn seconds_since_1970() {
        for (seconds, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (-1, "1969-12-31T23:59:59Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_577_835_000, "2019-12-31T23:30:00Z"),
            (-62_135_596_800, "0001-01-01T00:00:00Z"),
            (253_402_300_799, "9999-12-31T23:59:59Z"),
        ] {
            assert_eq!(Date::unix(seconds).unwrap().to_string(), text);
        }
        assert_eq!(Date::unix(-62_135_596_801), None);
        assert_eq!(Date::unix(253_402_300_800), None);
    }

    #[test]
    fn every_day_there_and_back() {
        let first = Date::local([1, 1, 1, 0, 0, 0]).unwrap().time(&TimeZone::UTC).day();
        let last = Date::local([9999, 12, 31, 0, 0, 0]).unwrap().time(&TimeZone::UTC).day();
        assert_eq!(last - first + 1, 3_652_059);
        for day in first..=last {
            let time = Time(day * DAY + 1);
            assert_eq!(time.date().unwrap().time(&TimeZone::UTC), time);
        }
        assert_eq!(Time((last + 1) * DAY).date(), None);
    }

    #[test]
    fn time_zone_of_the_user() {
        let home = TimeZone::get("Europe/Berlin").unwrap();
        for (text, local) in [
            ("2021-01-31T23:30:00Z", "2021-02-01T00:30:00"),
            ("2021-07-31T22:30:00Z", "2021-08-01T00:30:00"),
            ("2021-07-31T22:30:00", "2021-07-31T22:30:00"),
            ("2021-07-31T22:30:00-05:00", "2021-07-31T22:30:00"),
        ] {
            assert_eq!(text.parse::<Date>().unwrap().time(&home).date().unwrap().to_string(), local, "{text}");
        }
    }

    #[test]
    fn text_there_and_back() {
        for text in ["2021-05-03T14:07:09", "2021-05-03T14:07:09Z", "2021-05-03T14:07:09+02:00", "0001-01-01T00:00:00-11:30"] {
            assert_eq!(text.parse::<Date>().unwrap().to_string(), text);
        }
        for bad in
            ["", "2021-05-03", "2021-13-03T14:07:09", "2021-05-03 14:07:09", "2021-05-03T14:07:09+2", "2021-05-03T14:07:0ä"]
        {
            assert!(bad.parse::<Date>().is_err(), "{bad}");
        }
    }

    #[test]
    fn offsets() {
        let date = Date::local([2021, 5, 3, 14, 7, 9]).unwrap();
        for (minutes, text) in [(120, "+02:00"), (-210, "-03:30"), (0, "+00:00")] {
            let date = Date { zone: Zone::Offset(minutes), ..date };
            assert_eq!(date.to_string(), format!("2021-05-03T14:07:09{text}"));
        }
    }
}
