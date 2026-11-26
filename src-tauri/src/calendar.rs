use crate::{StoreError, Workspace};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rusqlite::{TransactionBehavior, params, types::Type};
use serde::{Deserialize, Serialize};
use std::{io, time::SystemTime};

#[derive(Serialize)]
pub struct Event {
    pub id: i64,
    #[serde(flatten)]
    pub fields: EventFields,
    pub editable: bool,
}

#[derive(Deserialize, Serialize)]
pub struct EventFields {
    pub title: String,
    pub start: String,
    pub end: String,
    pub location: String,
    pub notes: String,
    pub all_day: bool,
}

const LOCAL: &str = "provider_account_id IS NULL AND provider_event_id IS NULL AND provider_calendar_id IS NULL AND CASE WHEN json_valid(recurrence) THEN COALESCE(json_extract(recurrence,'$.frequency'),'none')='none' ELSE 0 END AND NOT EXISTS (SELECT 1 FROM settings WHERE key='provider_sync_account')";
const CONFLICT: &str = "This event changed or belongs to a connected calendar. Use the legacy app for connected or recurring events.";

impl Workspace {
    pub fn events(&self, start: Option<&str>, end: Option<&str>) -> rusqlite::Result<Vec<Event>> {
        let sql = format!(
            "SELECT id,title,start,end,location,notes,all_day,({LOCAL}) FROM events WHERE (provider_calendar_id IS NULL OR EXISTS (SELECT 1 FROM outlook_calendars WHERE id=events.provider_calendar_id AND selected=1 AND removed=0)) AND (?1 IS NULL OR substr(end,1,10)>=?1) AND (?2 IS NULL OR substr(start,1,10)<?2) ORDER BY start,id"
        );
        self.collect(&sql, params![start, end], |r| {
            Ok(Event {
                id: r.get(0)?,
                fields: EventFields {
                    title: r.get(1)?,
                    start: r.get(2)?,
                    end: r.get(3)?,
                    location: r.get(4)?,
                    notes: r.get(5)?,
                    all_day: r.get(6)?,
                },
                editable: r.get(7)?,
            })
        })
    }
    /// Export the calendar's visible cached events, without expanding or encoding recurrence.
    pub fn export_calendar_ics(&self) -> rusqlite::Result<String> {
        let stamp = DateTime::<Utc>::from(SystemTime::now()).format("%Y%m%dT%H%M%SZ");
        let mut output =
            String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//inkwell//Calendar//EN\r\n");
        for Event { id, fields, .. } in self.events(None, None)? {
            let (start, end) = export_dates(id, &fields)?;
            output.push_str("BEGIN:VEVENT\r\n");
            push_content_line(&mut output, &format!("UID:inkwell-{id}@localhost"));
            push_content_line(&mut output, &format!("DTSTAMP:{stamp}"));
            let value_type = if fields.all_day { ";VALUE=DATE" } else { "" };
            push_content_line(&mut output, &format!("DTSTART{value_type}:{start}"));
            push_content_line(&mut output, &format!("DTEND{value_type}:{end}"));
            for (name, value) in [
                ("SUMMARY", &fields.title),
                ("LOCATION", &fields.location),
                ("DESCRIPTION", &fields.notes),
            ] {
                push_content_line(&mut output, &format!("{name}:{}", escape_text(value)));
            }
            output.push_str("END:VEVENT\r\n");
        }
        output.push_str("END:VCALENDAR\r\n");
        Ok(output)
    }

    pub fn open_for_calendar(path: &std::path::Path) -> Result<Self, StoreError> {
        Self::connect(path, true)
    }
    pub fn save_local_event(
        &mut self,
        id: Option<i64>,
        prior: Option<EventFields>,
        fields: EventFields,
    ) -> Result<i64, StoreError> {
        use chrono::{Datelike, Duration, Utc};
        let parse = |value: &str| {
            if fields.all_day {
                chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                    .ok()
                    .and_then(|day| day.and_hms_opt(0, 0, 0))
                    .map(|time| time.and_utc())
            } else {
                chrono::DateTime::parse_from_rfc3339(value)
                    .ok()
                    .map(|time| time.with_timezone(&Utc))
            }
        };
        let times = parse(&fields.start)
            .zip(parse(&fields.end))
            .filter(|(start, end)| {
                (1970..=2100).contains(&start.year())
                    && end > start
                    && *end - *start <= Duration::days(366)
            });
        let (start, end) = times.ok_or(StoreError::Invalid("Enter valid event dates, with an end after the start and a duration of at most 366 days."))?;
        let (start, end) = (start.to_rfc3339(), end.to_rfc3339());
        let title = fields.title.trim();
        if title.is_empty()
            || title.chars().count() > 200
            || fields.location.chars().count() > 500
            || fields.notes.chars().count() > 10000
        {
            return Err(StoreError::Invalid(
                "Enter a title and an end after the start, within the field limits.",
            ));
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = if let Some(id) = id {
            let prior = prior.ok_or(StoreError::Invalid(CONFLICT))?;
            let sql = format!(
                "UPDATE events SET title=?,start=?,end=?,location=?,notes=?,all_day=?,timezone='UTC' WHERE id=? AND title=? AND start=? AND end=? AND location=? AND notes=? AND all_day=? AND ({LOCAL})"
            );
            if tx.execute(
                &sql,
                params![
                    title,
                    start,
                    end,
                    fields.location,
                    fields.notes,
                    fields.all_day,
                    id,
                    prior.title,
                    prior.start,
                    prior.end,
                    prior.location,
                    prior.notes,
                    prior.all_day
                ],
            )? != 1
            {
                return Err(StoreError::Invalid(CONFLICT));
            }
            id
        } else {
            if tx.execute("INSERT INTO events(title,start,end,location,notes,all_day,timezone) SELECT ?,?,?,?,?,?,'UTC' WHERE NOT EXISTS (SELECT 1 FROM settings WHERE key='provider_sync_account')", params![title,start,end,fields.location,fields.notes,fields.all_day])? != 1 { return Err(StoreError::Invalid(CONFLICT)); }
            tx.last_insert_rowid()
        };
        tx.commit()?;
        Ok(id)
    }
    pub fn delete_local_event(&mut self, id: i64, prior: EventFields) -> Result<(), StoreError> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sql = format!(
            "DELETE FROM events WHERE id=? AND title=? AND start=? AND end=? AND location=? AND notes=? AND all_day=? AND ({LOCAL})"
        );
        if tx.execute(
            &sql,
            params![
                id,
                prior.title,
                prior.start,
                prior.end,
                prior.location,
                prior.notes,
                prior.all_day
            ],
        )? != 1
        {
            return Err(StoreError::Invalid(CONFLICT));
        }
        tx.execute("DELETE FROM settings WHERE (key LIKE 'calendar-import:%' OR key LIKE 'calendar-reminder:%') AND CASE WHEN json_valid(value) THEN json_extract(value,'$.event_id') END=?", [id])?;
        tx.commit()?;
        Ok(())
    }
}

fn export_dates(id: i64, fields: &EventFields) -> rusqlite::Result<(String, String)> {
    let invalid = |column| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            Type::Text,
            Box::new(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Calendar event {id} has an invalid start or end date."),
            )),
        )
    };
    let format = |value: &str| {
        if fields.all_day {
            let date = NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .or_else(|_| DateTime::parse_from_rfc3339(value).map(|time| time.date_naive()))
                .ok()?;
            // All-day values are civil dates; the stored end is already exclusive.
            (1..=9999)
                .contains(&date.year())
                .then(|| date.format("%Y%m%d").to_string())
        } else {
            let time = DateTime::parse_from_rfc3339(value).ok()?.to_utc();
            (1..=9999)
                .contains(&time.year())
                .then(|| time.format("%Y%m%dT%H%M%SZ").to_string())
        }
    };
    let start = format(&fields.start).ok_or_else(|| invalid(2))?;
    let end = format(&fields.end).ok_or_else(|| invalid(3))?;
    // Compare at iCalendar's resolution so even sub-second input cannot emit an invalid DTEND.
    if end <= start {
        return Err(invalid(3));
    }
    Ok((start, end))
}

fn escape_text(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                chars.next_if_eq(&'\n');
                escaped.push_str("\\n");
            }
            '\n' => escaped.push_str("\\n"),
            '\\' | ',' | ';' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            '\t' => escaped.push(ch),
            ch if ch.is_ascii_control() => escaped.push('\u{fffd}'),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn push_content_line(output: &mut String, line: &str) {
    let mut width = 0;
    for ch in line.chars() {
        let bytes = ch.len_utf8();
        if width + bytes > 75 {
            output.push_str("\r\n ");
            width = 1;
        }
        output.push(ch);
        width += bytes;
    }
    output.push_str("\r\n");
}
