use chrono::{DateTime, Datelike, Days, Months, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Frequency {
    #[default]
    None,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Weekday {
    Mo,
    Tu,
    We,
    Th,
    Fr,
    Sa,
    Su,
}

impl Weekday {
    const MONDAY_FIRST: [Self; 7] = [
        Self::Mo,
        Self::Tu,
        Self::We,
        Self::Th,
        Self::Fr,
        Self::Sa,
        Self::Su,
    ];

    fn code(self) -> &'static str {
        match self {
            Self::Mo => "MO",
            Self::Tu => "TU",
            Self::We => "WE",
            Self::Th => "TH",
            Self::Fr => "FR",
            Self::Sa => "SA",
            Self::Su => "SU",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Recurrence {
    pub frequency: Frequency,
    pub interval: u32,
    pub count: u32,
    pub until: Option<NaiveDate>,
    pub weekdays: Vec<Weekday>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub month_day: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<i8>,
}

impl Default for Recurrence {
    fn default() -> Self {
        Self {
            frequency: Frequency::None,
            interval: 1,
            count: 10,
            until: None,
            weekdays: Vec::new(),
            month_day: None,
            ordinal: None,
        }
    }
}

impl Recurrence {
    pub fn validate(
        &self,
        start: DateTime<Utc>,
        timezone: &str,
        all_day: bool,
    ) -> Result<(), String> {
        self.context(start, timezone, all_day).map(|_| ())
    }

    pub fn occurrences(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        timezone: &str,
        all_day: bool,
    ) -> Option<Vec<(DateTime<Utc>, DateTime<Utc>)>> {
        let (zone, local_start) = self.context(start, timezone, all_day).ok()?;
        if end <= start {
            return None;
        }
        let local_end = local_time(zone, end).ok()?;
        if all_day && local_end.time() != chrono::NaiveTime::MIN {
            return None;
        }
        let wall_duration = local_end - local_start;
        let elapsed = end - start;
        self.starts(start, zone, local_start)
            .into_iter()
            .map(|(when, wall)| {
                if when == start {
                    return Some((start, end));
                }
                // Preserve local end time where possible. A gap or fold can make the
                // wall-clock interval unresolvable; keep its original elapsed length then.
                let finish = wall
                    .checked_add_signed(wall_duration)
                    .and_then(|local| {
                        let mapped = zone.from_local_datetime(&local);
                        [mapped.earliest(), mapped.latest()]
                            .into_iter()
                            .flatten()
                            .map(|candidate| candidate.with_timezone(&Utc))
                            .find(|candidate| *candidate > when)
                    })
                    .or_else(|| when.checked_add_signed(elapsed))?;
                Some((when, finish))
            })
            .collect()
    }

    /// `occurrence_count` is the number of emitted starts in the full series.
    pub fn rrule(&self, occurrence_count: usize) -> Option<String> {
        let frequency = match self.frequency {
            Frequency::None => return None,
            Frequency::Daily => "DAILY",
            Frequency::Weekly => "WEEKLY",
            Frequency::Monthly => "MONTHLY",
            Frequency::Yearly => "YEARLY",
        };
        if occurrence_count == 0 {
            return None;
        }
        let mut line = format!(
            "FREQ={frequency};INTERVAL={};COUNT={occurrence_count}",
            self.interval
        );
        if self.frequency == Frequency::Weekly && !self.weekdays.is_empty() {
            let mut days = Vec::new();
            for day in &self.weekdays {
                if !days.contains(&day.code()) {
                    days.push(day.code());
                }
            }
            line.push_str(";BYDAY=");
            line.push_str(&days.join(","));
        }
        self.validate_monthly().ok()?;
        if let Some(day) = self.month_day {
            line.push_str(&format!(";BYMONTHDAY={day}"));
        } else if let Some(n) = self.ordinal {
            line.push_str(&format!(";BYDAY={n}{}", self.weekdays[0].code()));
        }
        Some(line)
    }

    fn validate_monthly(&self) -> Result<(), String> {
        if self.frequency != Frequency::Monthly {
            if self.month_day.is_some() || self.ordinal.is_some() {
                return Err("Monthly selectors require a monthly repeat".into());
            }
            return Ok(());
        }
        match (self.month_day, self.ordinal, self.weekdays.as_slice()) {
            (None | Some(1..=31), None, []) | (None, Some(-1 | 1..=5), [_]) => Ok(()),
            _ => Err("Choose a day from 1 to 31 or a first through fifth or last weekday".into()),
        }
    }

    fn monthly_date(&self, anchor: NaiveDate, base_day: u32) -> Option<NaiveDate> {
        let Some(n) = self.ordinal else {
            return anchor.with_day(self.month_day.unwrap_or(base_day));
        };
        let weekday = Weekday::MONDAY_FIRST
            .iter()
            .position(|d| *d == self.weekdays[0])? as u32;
        let first = 1 + (weekday + 7 - anchor.weekday().num_days_from_monday()) % 7;
        if n == -1 {
            anchor
                .with_day(first + 28)
                .or_else(|| anchor.with_day(first + 21))
        } else {
            anchor.with_day(first + 7 * (n as u32 - 1))
        }
    }

    fn context(
        &self,
        start: DateTime<Utc>,
        timezone: &str,
        all_day: bool,
    ) -> Result<(Tz, NaiveDateTime), String> {
        if !(1..=365).contains(&self.interval) {
            return Err("Repeat interval must be between 1 and 365".into());
        }
        if !(1..=1000).contains(&self.count) {
            return Err("Repeat count must be between 1 and 1000".into());
        }
        self.validate_monthly()?;
        if self.weekdays.len() > 7 {
            return Err("Choose at most seven repeat weekdays".into());
        }
        let zone: Tz = timezone
            .parse()
            .map_err(|_| "Choose a valid IANA timezone")?;
        let zone = if all_day { chrono_tz::UTC } else { zone };
        let local_start = local_time(zone, start)?;
        if all_day && local_start.time() != chrono::NaiveTime::MIN {
            return Err("All-day dates must use UTC midnight and an exclusive end date".into());
        }
        if self.until.is_some_and(|until| until < local_start.date()) {
            return Err("Repeat end date must not precede the event".into());
        }
        Ok((zone, local_start))
    }

    fn starts(
        &self,
        start: DateTime<Utc>,
        zone: Tz,
        local_start: NaiveDateTime,
    ) -> Vec<(DateTime<Utc>, NaiveDateTime)> {
        if self.frequency == Frequency::None {
            return vec![(start, local_start)];
        }
        let first = local_start.date();
        let start_day = i64::from(first.weekday().num_days_from_monday());
        let offsets: Vec<i64> = if self.frequency == Frequency::Weekly && !self.weekdays.is_empty()
        {
            Weekday::MONDAY_FIRST
                .iter()
                .enumerate()
                .filter(|(_, day)| self.weekdays.contains(day))
                .map(|(day, _)| day as i64 - start_day)
                .collect()
        } else {
            vec![0]
        };

        let mut output = Vec::with_capacity(self.count as usize);
        let mut slots = 0;
        'periods: for step in (0..).step_by(self.interval as usize) {
            let Some(anchor) = (match self.frequency {
                Frequency::None => unreachable!(),
                Frequency::Daily => first.checked_add_days(Days::new(step as u64)),
                // Start at the base weekday, then apply offsets relative to Monday.
                Frequency::Weekly => first.checked_add_days(Days::new(step as u64 * 7)),
                Frequency::Monthly => first
                    .with_day(1)
                    .and_then(|date| date.checked_add_months(Months::new(step))),
                Frequency::Yearly => first
                    .year()
                    .checked_add_unsigned(step)
                    .and_then(|year| NaiveDate::from_ymd_opt(year, first.month(), 1)),
            }) else {
                break;
            };
            // An interval can select only impossible dates (e.g. every February 31).
            // Gregorian months repeat after 400 years, hence at most 4800 steps.
            if self.frequency == Frequency::Monthly
                && (self.until.is_some_and(|until| anchor > until)
                    || (slots == 0 && step > 4800 * self.interval))
            {
                break;
            }
            for &offset in &offsets {
                if step == 0 && offset < 0 {
                    continue;
                }
                let date = match self.frequency {
                    Frequency::Monthly => self.monthly_date(anchor, first.day()),
                    Frequency::Yearly => anchor.with_day(first.day()),
                    _ if offset < 0 => anchor.checked_sub_days(Days::new(offset.unsigned_abs())),
                    _ => anchor.checked_add_days(Days::new(offset as u64)),
                };
                let Some(date) = date else { continue };
                if date < first {
                    continue;
                }
                if self.until.is_some_and(|until| date > until) {
                    break 'periods;
                }
                let wall = date.and_time(local_start.time());
                // Match the archived scheduler: a DST gap consumes a slot, but an absent
                // calendar date (such as February 31) does not.
                slots += 1;
                if wall == local_start {
                    output.push((start, wall));
                } else if let Some(when) = zone.from_local_datetime(&wall).earliest() {
                    output.push((when.with_timezone(&Utc), wall));
                }
                if slots == self.count {
                    break 'periods;
                }
            }
        }
        output
    }
}

fn local_time(zone: Tz, instant: DateTime<Utc>) -> Result<NaiveDateTime, String> {
    let offset = zone.offset_from_utc_datetime(&instant.naive_utc()).fix();
    instant
        .naive_utc()
        .checked_add_offset(offset)
        .ok_or_else(|| "Event is outside the supported date range".into())
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use serde_json::{from_value, json, to_value};

    use super::*;

    fn utc(value: &str) -> DateTime<Utc> {
        value.parse().unwrap()
    }

    fn starts(rec: &Recurrence, start: &str, zone: &str, all_day: bool) -> Vec<DateTime<Utc>> {
        let start = utc(start);
        rec.occurrences(start, start + Duration::days(1), zone, all_day)
            .unwrap()
            .into_iter()
            .map(|(start, _)| start)
            .collect()
    }

    #[test]
    fn legacy_json_defaults_and_weekday_codes() {
        assert_eq!(
            from_value::<Recurrence>(json!({})).unwrap(),
            Recurrence::default()
        );
        let rec: Recurrence = from_value(json!({
            "frequency": "weekly", "weekdays": ["MO", "SU"], "until": "2026-05-10"
        }))
        .unwrap();
        assert_eq!(
            to_value(rec).unwrap(),
            json!({
                "frequency": "weekly", "interval": 1, "count": 10,
                "weekdays": ["MO", "SU"], "until": "2026-05-10"
            })
        );
        for invalid in [
            json!({"weekdays": ["Monday"]}),
            json!({"frequency": "WEEKLY"}),
        ] {
            assert!(from_value::<Recurrence>(invalid).is_err());
        }
    }

    #[test]
    fn validates_limits_and_start_local_date() {
        let start = utc("2026-05-09T01:00:00Z");
        let mut rec = Recurrence {
            until: NaiveDate::from_ymd_opt(2026, 5, 8),
            ..Default::default()
        };
        assert!(rec.validate(start, "America/New_York", false).is_ok());
        assert!(rec.validate(start, "UTC", false).is_err());
        assert!(rec.validate(start, "Not/A_Zone", false).is_err());
        rec.until = None;
        assert!(rec.validate(start, "UTC", true).is_err());
        for count in [0, 1001] {
            rec.count = count;
            assert!(rec.validate(start, "UTC", false).is_err());
        }
        rec.count = 1000;
        for interval in [0, 366] {
            rec.interval = interval;
            assert!(rec.validate(start, "UTC", false).is_err());
        }
        rec.interval = 365;
        assert!(rec.validate(start, "UTC", false).is_ok());
        rec.weekdays = vec![Weekday::Mo; 8];
        assert!(rec.validate(start, "UTC", false).is_err());
    }

    #[test]
    fn weekly_is_monday_anchored_and_excludes_nonselected_base_weekday() {
        let rec = Recurrence {
            frequency: Frequency::Weekly,
            interval: 2,
            count: 8,
            until: NaiveDate::from_ymd_opt(2026, 5, 24),
            weekdays: vec![Weekday::Su, Weekday::Mo, Weekday::Su],
            ..Default::default()
        };
        assert_eq!(
            starts(&rec, "2026-05-06T09:00:00Z", "UTC", false),
            [
                utc("2026-05-10T09:00:00Z"),
                utc("2026-05-18T09:00:00Z"),
                utc("2026-05-24T09:00:00Z"),
            ]
        );
        assert_eq!(
            rec.rrule(3).as_deref(),
            Some("FREQ=WEEKLY;INTERVAL=2;COUNT=3;BYDAY=SU,MO")
        );
        let empty = Recurrence {
            until: NaiveDate::from_ymd_opt(2026, 5, 6),
            ..rec
        };
        assert!(starts(&empty, "2026-05-06T09:00:00Z", "UTC", false).is_empty());
        assert_eq!(empty.rrule(0), None);
        let same_day = Recurrence {
            weekdays: vec![],
            count: 2,
            until: None,
            ..empty
        };
        assert_eq!(
            starts(&same_day, "2026-05-06T09:00:00Z", "UTC", false),
            [utc("2026-05-06T09:00:00Z"), utc("2026-05-20T09:00:00Z"),]
        );
    }

    #[test]
    fn monthly_selectors_validate_and_skip_missing_dates() {
        let start = "2026-01-15T09:00:00Z";
        for invalid in [
            json!({"month_day":0}),
            json!({"month_day":32}),
            json!({"ordinal":2}),
            json!({"weekdays":["MO"]}),
            json!({"ordinal":0,"weekdays":["MO"]}),
            json!({"ordinal":6,"weekdays":["MO"]}),
            json!({"ordinal":-2,"weekdays":["MO"]}),
            json!({"ordinal":1,"weekdays":["MO","MO"]}),
            json!({"ordinal":1,"weekdays":["MO"],"month_day":3}),
        ] {
            let mut rec: Recurrence = from_value(invalid).unwrap();
            rec.frequency = Frequency::Monthly;
            assert!(rec.validate(utc(start), "UTC", false).is_err());
            assert_eq!(rec.rrule(1), None);
        }
        let mut rec = Recurrence {
            frequency: Frequency::Monthly,
            month_day: Some(31),
            count: 2,
            ..Default::default()
        };
        assert_eq!(
            starts(&rec, start, "UTC", false),
            [utc("2026-01-31T09:00:00Z"), utc("2026-03-31T09:00:00Z")]
        );
        assert_eq!(
            rec.rrule(2).unwrap(),
            "FREQ=MONTHLY;INTERVAL=1;COUNT=2;BYMONTHDAY=31"
        );
        rec.interval = 12;
        assert!(starts(&rec, "2026-02-01T09:00:00Z", "UTC", false).is_empty());
        rec.frequency = Frequency::Yearly;
        assert!(rec.validate(utc(start), "UTC", false).is_err());
    }

    #[test]
    fn monthly_weekdays_respect_start_interval_count_and_inclusive_until() {
        let mut rec = Recurrence {
            frequency: Frequency::Monthly,
            weekdays: vec![Weekday::Mo],
            ordinal: Some(5),
            count: 2,
            ..Default::default()
        };
        let start = "2026-01-15T09:00:00Z";
        assert_eq!(
            starts(&rec, start, "UTC", false),
            [utc("2026-03-30T09:00:00Z"), utc("2026-06-29T09:00:00Z")]
        );
        assert_eq!(
            rec.rrule(2).unwrap(),
            "FREQ=MONTHLY;INTERVAL=1;COUNT=2;BYDAY=5MO"
        );
        rec.ordinal = Some(-1);
        assert_eq!(
            starts(&rec, start, "UTC", false),
            [utc("2026-01-26T09:00:00Z"), utc("2026-02-23T09:00:00Z")]
        );
        assert_eq!(
            rec.rrule(2).unwrap(),
            "FREQ=MONTHLY;INTERVAL=1;COUNT=2;BYDAY=-1MO"
        );
        rec.ordinal = Some(1);
        rec.interval = 2;
        rec.until = NaiveDate::from_ymd_opt(2026, 3, 2);
        assert_eq!(
            starts(&rec, start, "UTC", false),
            [utc("2026-03-02T09:00:00Z")]
        );
    }

    #[test]
    fn monthly_and_yearly_skip_missing_dates() {
        let monthly = Recurrence {
            frequency: Frequency::Monthly,
            count: 3,
            ..Default::default()
        };
        assert_eq!(
            starts(&monthly, "2026-01-31T09:00:00Z", "UTC", false),
            [
                utc("2026-01-31T09:00:00Z"),
                utc("2026-03-31T09:00:00Z"),
                utc("2026-05-31T09:00:00Z"),
            ]
        );
        let yearly = Recurrence {
            frequency: Frequency::Yearly,
            ..monthly
        };
        assert_eq!(
            starts(&yearly, "2096-02-29T09:00:00Z", "UTC", false),
            [
                utc("2096-02-29T09:00:00Z"),
                utc("2104-02-29T09:00:00Z"),
                utc("2108-02-29T09:00:00Z"),
            ]
        );
    }

    #[test]
    fn daily_skips_gap_and_keeps_wall_time_using_legacy_count_budget() {
        let rec = Recurrence {
            frequency: Frequency::Daily,
            count: 3,
            ..Default::default()
        };
        let zone = "America/New_York";
        let start = utc("2026-03-07T07:30:00Z");
        assert_eq!(
            rec.occurrences(start, start + Duration::hours(1), zone, false)
                .unwrap(),
            [
                (start, utc("2026-03-07T08:30:00Z")),
                (utc("2026-03-09T06:30:00Z"), utc("2026-03-09T07:30:00Z")),
            ]
        );
        assert_eq!(
            rec.rrule(2).as_deref(),
            Some("FREQ=DAILY;INTERVAL=1;COUNT=2")
        );
    }

    #[test]
    fn timed_duration_is_local_and_a_base_fold_keeps_its_instant() {
        let daily = Recurrence {
            frequency: Frequency::Daily,
            count: 2,
            ..Default::default()
        };
        let zone = "America/New_York";
        let start = utc("2026-03-08T06:30:00Z");
        let end = utc("2026-03-08T07:30:00Z");
        assert_eq!(
            daily.occurrences(start, end, zone, false).unwrap(),
            [
                (start, end),
                (utc("2026-03-09T05:30:00Z"), utc("2026-03-09T07:30:00Z")),
            ]
        );
        assert_eq!(
            starts(&daily, "2026-10-31T05:30:00Z", zone, false),
            [utc("2026-10-31T05:30:00Z"), utc("2026-11-01T05:30:00Z"),]
        );
        assert_eq!(
            starts(&daily, "2026-11-01T06:30:00Z", zone, false),
            [utc("2026-11-01T06:30:00Z"), utc("2026-11-02T06:30:00Z"),]
        );
    }

    #[test]
    fn all_day_is_utc_and_nonrecurring_preserves_bounds() {
        let start = utc("2026-03-08T00:00:00Z");
        let end = utc("2026-03-10T00:00:00Z");
        let once = Recurrence::default();
        let zone = "America/New_York";
        assert_eq!(
            once.occurrences(start, end, zone, true).unwrap(),
            [(start, end)]
        );
        assert_eq!(once.rrule(1), None);
        assert!(
            once.occurrences(start, end + Duration::hours(1), zone, true)
                .is_none()
        );
        assert!(once.occurrences(end, start, zone, true).is_none());
        let daily = Recurrence {
            frequency: Frequency::Daily,
            count: 2,
            ..once
        };
        assert_eq!(
            daily.occurrences(start, end, zone, true).unwrap(),
            [
                (start, end),
                (utc("2026-03-09T00:00:00Z"), utc("2026-03-11T00:00:00Z")),
            ]
        );
    }
}
