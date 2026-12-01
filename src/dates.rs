//! Date helpers for IMAP (INTERNALDATE, SEARCH) and RFC 5322 headers.

use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate, TimeZone, Utc};

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn month_num(s: &str) -> Option<u32> {
    MONTHS.iter().position(|m| m.eq_ignore_ascii_case(s.get(..3).unwrap_or(s))).map(|p| p as u32 + 1)
}

/// Lenient RFC 2822 date parser (handles missing weekday, comments,
/// named zones, two-digit years and other real-world noise).
pub fn parse_rfc2822(s: &str) -> Option<DateTime<FixedOffset>> {
    if let Ok(d) = DateTime::parse_from_rfc2822(s.trim()) {
        return Some(d);
    }
    // Strip comments and weekday.
    let mut clean = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => clean.push(c),
            _ => {}
        }
    }
    let clean = clean.replace(',', " ");
    let mut toks: Vec<&str> = clean.split_whitespace().collect();
    if let Some(f) = toks.first() {
        if f.chars().all(|c| c.is_ascii_alphabetic()) && month_num(f).is_none() {
            toks.remove(0);
        }
    }
    if toks.len() < 3 {
        return None;
    }
    // Accept "12 Jan 2024" and "Jan 12 2024".
    let (day, mon, year, rest) = if let Ok(d) = toks[0].parse::<u32>() {
        (d, month_num(toks[1])?, toks[2], &toks[3..])
    } else {
        (toks[1].parse::<u32>().ok()?, month_num(toks[0])?, toks[2], &toks[3..])
    };
    let mut year: i32 = year.parse().ok()?;
    if year < 50 {
        year += 2000;
    } else if year < 100 {
        year += 1900;
    }
    let (mut h, mut m, mut sec) = (0, 0, 0);
    let mut zone = 0i32;
    for t in rest {
        if t.contains(':') {
            let p: Vec<&str> = t.split(':').collect();
            h = p.first().and_then(|v| v.parse().ok()).unwrap_or(0);
            m = p.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            sec = p.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
        } else if (t.starts_with('+') || t.starts_with('-')) && t.len() == 5 {
            if let Ok(v) = t[1..].parse::<i32>() {
                let secs = (v / 100) * 3600 + (v % 100) * 60;
                zone = if t.starts_with('-') { -secs } else { secs };
            }
        } else {
            zone = match t.to_ascii_uppercase().as_str() {
                "EST" => -5 * 3600,
                "EDT" => -4 * 3600,
                "CST" => -6 * 3600,
                "CDT" => -5 * 3600,
                "MST" => -7 * 3600,
                "MDT" => -6 * 3600,
                "PST" => -8 * 3600,
                "PDT" => -7 * 3600,
                "CET" => 3600,
                "CEST" => 7200,
                _ => zone,
            };
        }
    }
    let off = FixedOffset::east_opt(zone)?;
    let nd = NaiveDate::from_ymd_opt(year, mon, day)?;
    let ndt = nd.and_hms_opt(h.min(23), m.min(59), sec.min(59))?;
    off.from_local_datetime(&ndt).single()
}

/// Days since 0001-01-01 (comparable day number).
pub fn day_number(d: NaiveDate) -> i64 {
    d.num_days_from_ce() as i64
}

/// Day number of a unix timestamp in local time.
pub fn day_of_timestamp(ts: i64) -> i64 {
    match Local.timestamp_opt(ts, 0).single() {
        Some(dt) => day_number(dt.date_naive()),
        None => 0,
    }
}

/// Parse an IMAP `date` (e.g. `1-Feb-1994`).
pub fn parse_imap_date(s: &str) -> Option<NaiveDate> {
    let p: Vec<&str> = s.trim().split('-').collect();
    if p.len() != 3 {
        return None;
    }
    let d: u32 = p[0].trim().parse().ok()?;
    let m = month_num(p[1])?;
    let y: i32 = p[2].parse().ok()?;
    NaiveDate::from_ymd_opt(y, m, d)
}

/// Parse an IMAP `date-time` (e.g. ` 7-Feb-1994 21:52:25 -0800`).
pub fn parse_imap_datetime(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date, rest) = s.split_once(' ')?;
    let (time, zone) = rest.trim().split_once(' ')?;
    let nd = parse_imap_date(date)?;
    let t: Vec<u32> = time.split(':').filter_map(|v| v.parse().ok()).collect();
    if t.len() != 3 {
        return None;
    }
    let ndt = nd.and_hms_opt(t[0], t[1], t[2])?;
    let z = zone.trim();
    let sign = if z.starts_with('-') { -1 } else { 1 };
    let v: i32 = z.get(1..)?.parse().ok()?;
    let off = FixedOffset::east_opt(sign * ((v / 100) * 3600 + (v % 100) * 60))?;
    Some(off.from_local_datetime(&ndt).single()?.timestamp())
}

/// Format a unix timestamp as an IMAP `date-time` in local time.
pub fn format_imap_datetime(ts: i64) -> String {
    let dt = Local.timestamp_opt(ts, 0).single().unwrap_or_else(|| Utc.timestamp_opt(0, 0).unwrap().into());
    dt.format("%d-%b-%Y %H:%M:%S %z").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc2822_variants() {
        assert!(parse_rfc2822("Mon, 7 Feb 1994 21:52:25 -0800").is_some());
        assert!(parse_rfc2822("7 Feb 1994 21:52:25 -0800 (PST)").is_some());
        assert!(parse_rfc2822("Mon, 07 Feb 94 21:52 PST").is_some());
        assert!(parse_rfc2822("garbage").is_none());
    }

    #[test]
    fn imap_dates() {
        assert_eq!(parse_imap_date("1-Feb-1994"), NaiveDate::from_ymd_opt(1994, 2, 1));
        let ts = parse_imap_datetime(" 7-Feb-1994 21:52:25 -0800").unwrap();
        assert_eq!(ts, 760686745);
        assert!(format_imap_datetime(ts).contains("1994"));
    }
}
