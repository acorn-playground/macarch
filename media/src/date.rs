//! Times, as seconds since 1970 (a fraction for the rest), and RISC OS's:
//! hundredths of a second since 1900, in five bytes.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the start of 1970, UTC.
pub type Timestamp = f64;

/// Seconds from the start of 1900 to the start of 1970.
const FROM_1900: f64 = 2_208_988_800.0;
/// Seconds from the start of 1970 to the start of 2001, which Apple's
/// Foundation counts from: times are rounded as it rounds them, so a file's
/// date comes to the same hundredth.
const TO_2001: i64 = 978_307_200;

pub fn now() -> Timestamp {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Seconds since 1970 and nanoseconds (as `stat` gives a file's time).
pub fn from_parts(seconds: i64, nanoseconds: u32) -> Timestamp {
    ((seconds - TO_2001) as f64 + 1e-9 * nanoseconds as f64) + TO_2001 as f64
}

/// The load and execution addresses of a file of `file_type` (12 bits)
/// stamped `date`.
pub fn stamp(file_type: u16, date: Timestamp) -> (u32, u32) {
    let cs = ((date + FROM_1900) * 100.0).max(0.0) as u64;
    (0xFFF0_0000 | (file_type as u32 & 0xFFF) << 8 | (cs >> 32) as u32 & 0xFF, cs as u32)
}

/// The date in a typed file's addresses.
pub fn from_stamp(load: u32, exec: u32) -> Timestamp {
    let cs = ((load & 0xFF) as u64) << 32 | exec as u64;
    let t = cs as f64 / 100.0 - FROM_1900;
    (t - TO_2001 as f64) + TO_2001 as f64
}

/// Days from 1 January 1970 to a date in the Gregorian calendar; months
/// and days beyond their ranges carry over.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year + (month - 1).div_euclid(12);
    let month = (month - 1).rem_euclid(12) + 1;
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// A ZIP archive's MS-DOS date and time, read as UTC.
pub fn from_dos(date: u16, time: u16) -> Timestamp {
    let (date, time) = (date as i64, time as i64);
    let days = days_from_civil(1980 + (date >> 9), date >> 5 & 15, date & 31);
    (days * 86_400 + (time >> 11) * 3600 + (time >> 5 & 63) * 60 + (time & 31) * 2) as f64
}
