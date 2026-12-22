//! Zero-dependency 5-field UTC cron expression parser and matcher.

use chrono::{DateTime, Datelike, Timelike, Utc};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CronError {
    #[error("cron expression must have 5 fields (min hour dom month dow), got {0}")]
    FieldCount(usize),
    #[error("invalid cron field '{field}': {value}")]
    InvalidField { field: &'static str, value: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    doms: Vec<u32>,
    months: Vec<u32>,
    dows: Vec<u32>,
    dom_any: bool,
    dow_any: bool,
}

fn parse_field(field: &'static str, raw: &str, min: u32, max: u32) -> Result<Vec<u32>, CronError> {
    let mut vals = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(CronError::InvalidField {
                field,
                value: raw.to_string(),
            });
        }
        let (range_str, step) = if let Some((l, r)) = part.split_once('/') {
            let s: u32 = r.parse().map_err(|_| CronError::InvalidField {
                field,
                value: raw.to_string(),
            })?;
            if s == 0 {
                return Err(CronError::InvalidField {
                    field,
                    value: raw.to_string(),
                });
            }
            (l, s)
        } else {
            (part, 1)
        };
        let (lo, hi) = if range_str == "*" {
            (min, max)
        } else if let Some((a, b)) = range_str.split_once('-') {
            let a_v: u32 = a.parse().map_err(|_| CronError::InvalidField {
                field,
                value: raw.to_string(),
            })?;
            let b_v: u32 = b.parse().map_err(|_| CronError::InvalidField {
                field,
                value: raw.to_string(),
            })?;
            (a_v, b_v)
        } else {
            let v: u32 = range_str.parse().map_err(|_| CronError::InvalidField {
                field,
                value: raw.to_string(),
            })?;
            if step > 1 {
                (v, max)
            } else {
                (v, v)
            }
        };
        if lo < min || hi > max || lo > hi {
            return Err(CronError::InvalidField {
                field,
                value: raw.to_string(),
            });
        }
        let mut cur = lo;
        while cur <= hi {
            vals.push(cur);
            match cur.checked_add(step) {
                Some(n) => cur = n,
                None => break,
            }
        }
    }
    vals.sort_unstable();
    vals.dedup();
    Ok(vals)
}

impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self, CronError> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(CronError::FieldCount(parts.len()));
        }
        let minutes = parse_field("minute", parts[0], 0, 59)?;
        let hours = parse_field("hour", parts[1], 0, 23)?;
        let doms = parse_field("dom", parts[2], 1, 31)?;
        let months = parse_field("month", parts[3], 1, 12)?;
        let mut dows = parse_field("dow", parts[4], 0, 7)?;
        if dows.contains(&7) {
            dows.retain(|&v| v != 7);
            dows.push(0);
            dows.sort_unstable();
            dows.dedup();
        }
        Ok(Self {
            minutes,
            hours,
            doms,
            months,
            dows,
            dom_any: parts[2] == "*",
            dow_any: parts[4] == "*",
        })
    }

    pub fn matches(&self, dt: DateTime<Utc>) -> bool {
        if !self.minutes.contains(&dt.minute())
            || !self.hours.contains(&dt.hour())
            || !self.months.contains(&dt.month())
        {
            return false;
        }
        let dom_ok = self.doms.contains(&dt.day());
        let dow_num = dt.weekday().num_days_from_sunday();
        let dow_ok = self.dows.contains(&dow_num);
        if self.dom_any && self.dow_any {
            true
        } else if self.dom_any {
            dow_ok
        } else if self.dow_any {
            dom_ok
        } else {
            dom_ok || dow_ok
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn matches_standard_cron_expressions() {
        let sched = CronSchedule::parse("*/15 2-4 * * 1-5").unwrap();
        // 2026-12-22 is Tuesday (dow=2).
        assert!(sched.matches(Utc.with_ymd_and_hms(2026, 12, 22, 2, 0, 0).unwrap()));
        assert!(sched.matches(Utc.with_ymd_and_hms(2026, 12, 22, 3, 45, 0).unwrap()));
        assert!(!sched.matches(Utc.with_ymd_and_hms(2026, 12, 22, 3, 10, 0).unwrap()));
        assert!(!sched.matches(Utc.with_ymd_and_hms(2026, 12, 22, 5, 0, 0).unwrap()));
        // 2026-12-20 is Sunday (dow=0).
        assert!(!sched.matches(Utc.with_ymd_and_hms(2026, 12, 20, 2, 0, 0).unwrap()));

        let sun = CronSchedule::parse("0 9 * * 7").unwrap();
        assert!(sun.matches(Utc.with_ymd_and_hms(2026, 12, 20, 9, 0, 0).unwrap()));

        assert!(CronSchedule::parse("0 9 * *").is_err());
        assert!(CronSchedule::parse("*/0 * * * *").is_err());
        assert!(CronSchedule::parse("61 * * * *").is_err());
    }
}
