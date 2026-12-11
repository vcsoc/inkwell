pub use crate::calendar_recurrence::{Frequency, Recurrence, Weekday};
use crate::{StoreError, Workspace};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rusqlite::{Row, TransactionBehavior, params, types::Type};
use serde::{Deserialize, Serialize};
use std::{io, time::SystemTime};

#[derive(Serialize)]
pub struct Event {
    pub id: i64,
    pub calendar_id: String,
    #[serde(flatten)]
    pub fields: EventFields,
    pub editable: bool,
    pub color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_end: Option<String>,
}

#[derive(Serialize)]
pub struct CalendarSource {
    pub id: String,
    pub name: String,
    pub account: Option<String>,
    pub visible_by_default: bool,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct EventFields {
    pub title: String,
    pub start: String,
    pub end: String,
    pub location: String,
    pub notes: String,
    pub all_day: bool,
    #[serde(default = "utc_zone")]
    pub timezone: String,
    #[serde(default)]
    pub recurrence: Recurrence,
}

fn utc_zone() -> String {
    "UTC".into()
}
const LOCAL: &str =
    "provider_account_id IS NULL AND provider_event_id IS NULL AND provider_calendar_id IS NULL";
const CONFLICT: &str =
    "This event changed or belongs to a connected calendar. Refresh before editing it.";
const COLOR_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS preview_event_colors (event_id INTEGER PRIMARY KEY, color TEXT NOT NULL)";
const FIELDS: &str = "title,start,end,location,notes,all_day,timezone,recurrence";
const PERSONAL_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS preview_personal_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, start TEXT NOT NULL, end TEXT NOT NULL,
    location TEXT NOT NULL, notes TEXT NOT NULL, all_day INTEGER NOT NULL, timezone TEXT NOT NULL, recurrence TEXT NOT NULL
)";

fn event_row(row: &Row<'_>) -> rusqlite::Result<Event> {
    let raw: String = row.get(8)?;
    let recurrence = serde_json::from_str(&raw);
    let timezone: String = row.get(7)?;
    let editable =
        row.get::<_, bool>(9)? && recurrence.is_ok() && timezone.parse::<chrono_tz::Tz>().is_ok();
    Ok(Event {
        id: row.get(0)?,
        calendar_id: row.get(10)?,
        fields: EventFields {
            title: row.get(1)?,
            start: row.get(2)?,
            end: row.get(3)?,
            location: row.get(4)?,
            notes: row.get(5)?,
            all_day: row.get(6)?,
            timezone,
            recurrence: recurrence.unwrap_or_default(),
        },
        editable,
        color: String::new(),
        series_start: None,
        series_end: None,
    })
}

impl Workspace {
    pub fn calendar_sources(&self) -> rusqlite::Result<Vec<CalendarSource>> {
        let mut sources = vec![CalendarSource {
            id: "local".into(),
            name: "Personal / local".into(),
            account: None,
            visible_by_default: true,
        }];
        sources.extend(self.collect(
            "SELECT 'outlook:' || c.id, c.name, a.email, c.selected FROM outlook_calendars c
             LEFT JOIN accounts a ON a.id=c.account_id WHERE c.removed=0 ORDER BY c.id",
            [],
            |r| {
                Ok(CalendarSource {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    account: r.get(2)?,
                    visible_by_default: r.get(3)?,
                })
            },
        )?);
        Ok(sources)
    }

    pub fn display_events(
        &self,
        start: Option<&str>,
        end: Option<&str>,
    ) -> rusqlite::Result<Vec<Event>> {
        self.events_with_scope(start, end, true)
    }

    pub fn events(&self, start: Option<&str>, end: Option<&str>) -> rusqlite::Result<Vec<Event>> {
        self.events_with_scope(start, end, false)
    }

    fn events_with_scope(
        &self,
        start: Option<&str>,
        end: Option<&str>,
        include_unselected: bool,
    ) -> rusqlite::Result<Vec<Event>> {
        let has_personal: bool = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='preview_personal_events')", [], |r| r.get(0),
        )?;
        let date_filter = "(?1 IS NULL OR substr(end,1,10)>=?1 OR CASE WHEN json_valid(recurrence) THEN json_extract(recurrence,'$.frequency')<>'none' ELSE 0 END) AND (?2 IS NULL OR substr(start,1,10)<?2)";
        let mut sql = format!(
            "SELECT id,{FIELDS},({LOCAL}),COALESCE('outlook:' || provider_calendar_id, 'local')
             FROM events WHERE (provider_calendar_id IS NULL OR EXISTS (
                 SELECT 1 FROM outlook_calendars WHERE id=events.provider_calendar_id
                 AND (?3 OR selected=1) AND removed=0)) AND {date_filter}"
        );
        if has_personal {
            sql.push_str(&format!(
                " UNION ALL SELECT -id,{FIELDS},1,'local' FROM preview_personal_events WHERE {date_filter}"
            ));
        }
        sql.push_str(" ORDER BY start,id");
        let mut records = self.collect(&sql, params![start, end, include_unselected], event_row)?;
        let has_color: bool = self.0.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='preview_event_colors')", [], |r| r.get(0))?;
        if has_color {
            let colors = self
                .collect("SELECT event_id,color FROM preview_event_colors", [], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })?
                .into_iter()
                .collect::<std::collections::HashMap<_, _>>();
            for event in &mut records {
                if let Some(color) = colors.get(&event.id) {
                    event.color.clone_from(color);
                }
            }
        }
        if start.is_none() && end.is_none() {
            return Ok(records);
        }
        let mut expanded = Vec::new();
        for event in records.drain(..) {
            if event.fields.recurrence.frequency == Frequency::None {
                expanded.push(event);
                continue;
            }
            for (when, finish) in series(&event.fields).unwrap_or_default() {
                let day = when.format("%Y-%m-%d").to_string();
                let last = finish.format("%Y-%m-%d").to_string();
                if start.is_some_and(|bound| last.as_str() < bound)
                    || end.is_some_and(|bound| day.as_str() >= bound)
                {
                    continue;
                }
                if expanded.len() >= 5000 {
                    return Err(rusqlite::Error::InvalidQuery);
                }
                let mut fields = event.fields.clone();
                fields.start = when.to_rfc3339();
                fields.end = finish.to_rfc3339();
                expanded.push(Event {
                    id: event.id,
                    calendar_id: event.calendar_id.clone(),
                    fields,
                    editable: event.editable,
                    color: event.color.clone(),
                    series_start: Some(event.fields.start.clone()),
                    series_end: Some(event.fields.end.clone()),
                });
            }
        }
        expanded.sort_by(|a, b| (&a.fields.start, a.id).cmp(&(&b.fields.start, b.id)));
        Ok(expanded)
    }
    /// Export occurrences explicitly to retain exact civil dates and DST-adjusted times.
    pub fn export_calendar_ics(&self) -> rusqlite::Result<String> {
        let stamp = DateTime::<Utc>::from(SystemTime::now()).format("%Y%m%dT%H%M%SZ");
        let mut output =
            String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//inkwell//Calendar//EN\r\n");
        for Event { id, fields, .. } in self.events(None, None)? {
            if fields.recurrence.frequency == Frequency::None {
                write_ics_event(&mut output, id, &format!("inkwell-{id}"), &fields, &stamp)?;
            } else {
                for (when, finish) in series(&fields).unwrap_or_default() {
                    let uid = format!("inkwell-{id}-{}", when.timestamp());
                    let occurrence = EventFields {
                        start: when.to_rfc3339(),
                        end: finish.to_rfc3339(),
                        ..fields.clone()
                    };
                    write_ics_event(&mut output, id, &uid, &occurrence, &stamp)?;
                }
            }
        }
        output.push_str("END:VCALENDAR\r\n");
        Ok(output)
    }

    pub fn open_for_calendar(path: &std::path::Path) -> Result<Self, StoreError> {
        Self::connect(path, true)
    }
    pub fn set_event_color(&mut self, id: i64, color: &str) -> Result<(), StoreError> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (table, stored_id) = if id < 0 {
            (
                "preview_personal_events",
                id.checked_neg().ok_or(StoreError::Invalid(CONFLICT))?,
            )
        } else {
            ("events", id)
        };
        let exists: bool = tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id=?)"),
            [stored_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(StoreError::Invalid(CONFLICT));
        }
        set_color(&tx, id, color)?;
        tx.commit()?;
        Ok(())
    }
    pub fn save_local_event(
        &mut self,
        id: Option<i64>,
        prior: Option<EventFields>,
        fields: EventFields,
    ) -> Result<i64, StoreError> {
        let (start, end) = validated_dates(&fields)?;
        self.save_event(id, prior, fields, start, end, false)
    }

    pub fn create_personal_event(&mut self, fields: EventFields) -> Result<i64, StoreError> {
        let (start, end) = validated_dates(&fields)?;
        self.save_event(None, None, fields, start, end, true)
    }

    fn save_event(
        &mut self,
        id: Option<i64>,
        prior: Option<EventFields>,
        mut fields: EventFields,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        personal: bool,
    ) -> Result<i64, StoreError> {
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
        if fields.all_day {
            fields.timezone = utc_zone();
        }
        if fields.timezone.parse::<chrono_tz::Tz>().is_err()
            || fields
                .recurrence
                .occurrences(start, end, &fields.timezone, fields.all_day)
                .is_none_or(|items| items.is_empty())
        {
            return Err(StoreError::Invalid(
                "Enter a valid repeat pattern, interval, count and end date.",
            ));
        }
        let recurrence = serde_json::to_string(&fields.recurrence)
            .map_err(|_| StoreError::Invalid("Invalid recurrence."))?;
        let start = start.to_rfc3339();
        let end = end.to_rfc3339();
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let own_table = personal || id.is_some_and(|id| id < 0);
        if own_table {
            tx.execute_batch(PERSONAL_SCHEMA)?;
        }
        let table = if own_table {
            "preview_personal_events"
        } else {
            "events"
        };
        let id = if let Some(id) = id {
            let stored_id = check_prior(&tx, id, prior.as_ref())?;
            // This row was verified unlinked. The legacy auto-adoption trigger must not turn this edit into an Outlook create.
            let inserted_guard = if own_table {
                0
            } else {
                tx.execute("INSERT OR IGNORE INTO settings(key,value) VALUES('provider_calendar_pull','preview-local-edit')", [])?
            };
            let sql = format!(
                "UPDATE {table} SET title=?,start=?,end=?,location=?,notes=?,all_day=?,timezone=?,recurrence=? WHERE id=?"
            );
            tx.execute(
                &sql,
                params![
                    title,
                    start,
                    end,
                    fields.location,
                    fields.notes,
                    fields.all_day,
                    fields.timezone,
                    recurrence,
                    stored_id
                ],
            )?;
            if inserted_guard != 0 {
                tx.execute(
                    "DELETE FROM settings WHERE key='provider_calendar_pull'",
                    [],
                )?;
            }
            id
        } else {
            let guard = if own_table {
                ""
            } else {
                " WHERE NOT EXISTS (SELECT 1 FROM settings WHERE key='provider_sync_account')"
            };
            let sql = format!("INSERT INTO {table}({FIELDS}) SELECT ?,?,?,?,?,?,?,?{guard}");
            if tx.execute(
                &sql,
                params![
                    title,
                    start,
                    end,
                    fields.location,
                    fields.notes,
                    fields.all_day,
                    fields.timezone,
                    recurrence
                ],
            )? != 1
            {
                return Err(StoreError::Invalid(CONFLICT));
            }
            let row = tx.last_insert_rowid();
            if own_table { -row } else { row }
        };
        tx.commit()?;
        Ok(id)
    }
    pub fn delete_local_event(&mut self, id: i64, prior: EventFields) -> Result<(), StoreError> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if id < 0 {
            tx.execute_batch(PERSONAL_SCHEMA)?;
        }
        let stored_id = check_prior(&tx, id, Some(&prior))?;
        if id < 0 {
            tx.execute(
                "DELETE FROM preview_personal_events WHERE id=?",
                [stored_id],
            )?;
        } else {
            tx.execute("DELETE FROM events WHERE id=?", [stored_id])?;
            tx.execute("DELETE FROM settings WHERE (key LIKE 'calendar-import:%' OR key LIKE 'calendar-reminder:%') AND CASE WHEN json_valid(value) THEN json_extract(value,'$.event_id') END=?", [id])?;
        }
        let has_colors: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='preview_event_colors')", [], |r| r.get(0))?;
        if has_colors {
            tx.execute("DELETE FROM preview_event_colors WHERE event_id=?", [id])?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn set_color(tx: &rusqlite::Transaction<'_>, id: i64, color: &str) -> Result<(), StoreError> {
    if !color.is_empty()
        && !(color.len() == 7
            && color.starts_with('#')
            && color[1..].bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(StoreError::Invalid("Choose a valid calendar color."));
    }
    tx.execute_batch(COLOR_SCHEMA)?;
    if color.is_empty() {
        tx.execute("DELETE FROM preview_event_colors WHERE event_id=?", [id])?;
    } else {
        tx.execute("INSERT INTO preview_event_colors(event_id,color) VALUES(?,?) ON CONFLICT(event_id) DO UPDATE SET color=excluded.color", (id,color))?;
    }
    Ok(())
}

fn check_prior(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    prior: Option<&EventFields>,
) -> Result<i64, StoreError> {
    use rusqlite::OptionalExtension;
    let (table, editable, stored_id) = if id < 0 {
        (
            "preview_personal_events",
            "1",
            id.checked_neg().ok_or(StoreError::Invalid(CONFLICT))?,
        )
    } else {
        ("events", LOCAL, id)
    };
    let sql = format!("SELECT id,{FIELDS},({editable}),'local' FROM {table} WHERE id=?");
    let found = tx.query_row(&sql, [stored_id], event_row).optional()?;
    if !found.is_some_and(|event| event.editable && Some(&event.fields) == prior) {
        return Err(StoreError::Invalid(CONFLICT));
    }
    Ok(stored_id)
}

fn event_date(value: &str, all_day: bool) -> Option<DateTime<Utc>> {
    if all_day && let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        return Some(date.and_hms_opt(0, 0, 0)?.and_utc());
    }
    let time = DateTime::parse_from_rfc3339(value).ok()?;
    if all_day {
        Some(time.date_naive().and_hms_opt(0, 0, 0)?.and_utc())
    } else {
        Some(time.to_utc())
    }
}

fn validated_dates(fields: &EventFields) -> Result<(DateTime<Utc>, DateTime<Utc>), StoreError> {
    event_date(&fields.start, fields.all_day).zip(event_date(&fields.end, fields.all_day))
        .filter(|(start, end)| (1970..=2100).contains(&start.year()) && end > start && *end - *start <= chrono::Duration::days(366))
        .ok_or(StoreError::Invalid("Enter valid event dates, with an end after the start and a duration of at most 366 days."))
}

fn series(fields: &EventFields) -> Option<Vec<(DateTime<Utc>, DateTime<Utc>)>> {
    fields.recurrence.occurrences(
        event_date(&fields.start, fields.all_day)?,
        event_date(&fields.end, fields.all_day)?,
        &fields.timezone,
        fields.all_day,
    )
}

fn write_ics_event(
    output: &mut String,
    id: i64,
    uid: &str,
    fields: &EventFields,
    stamp: &impl std::fmt::Display,
) -> rusqlite::Result<()> {
    let (start, end) = export_dates(id, fields)?;
    output.push_str("BEGIN:VEVENT\r\n");
    push_content_line(output, &format!("UID:{uid}@localhost"));
    push_content_line(output, &format!("DTSTAMP:{stamp}"));
    let value_type = if fields.all_day { ";VALUE=DATE" } else { "" };
    push_content_line(output, &format!("DTSTART{value_type}:{start}"));
    push_content_line(output, &format!("DTEND{value_type}:{end}"));
    for (name, value) in [
        ("SUMMARY", &fields.title),
        ("LOCATION", &fields.location),
        ("DESCRIPTION", &fields.notes),
    ] {
        push_content_line(output, &format!("{name}:{}", escape_text(value)));
    }
    output.push_str("END:VEVENT\r\n");
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_display_includes_cached_unselected_sources_without_changing_export() {
        let db = Workspace(rusqlite::Connection::open_in_memory().unwrap());
        db.0.execute_batch(
            "CREATE TABLE accounts(id INTEGER PRIMARY KEY, email TEXT);
             INSERT INTO accounts VALUES(7,'work@example.test');
             CREATE TABLE outlook_calendars(id INTEGER PRIMARY KEY, account_id INTEGER, name TEXT, selected INTEGER, removed INTEGER);
             INSERT INTO outlook_calendars VALUES(1,7,'Work',1,0),(2,7,'Travel',0,0),(3,7,'Removed',1,1),(4,7,'Empty',1,0);
             CREATE TABLE events(id INTEGER PRIMARY KEY, title TEXT, start TEXT, end TEXT, location TEXT DEFAULT '', notes TEXT DEFAULT '', all_day INTEGER DEFAULT 1, timezone TEXT DEFAULT 'UTC', recurrence TEXT DEFAULT '{\"frequency\":\"none\"}', provider_account_id INTEGER, provider_event_id TEXT, provider_calendar_id INTEGER);
             INSERT INTO events(id,title,start,end,provider_calendar_id) VALUES
               (1,'Work event','2026-03-05','2026-03-06',1),
               (2,'Travel event','2026-03-05','2026-03-06',2),
               (3,'Removed event','2026-03-05','2026-03-06',3),
               (4,'Local event','2026-03-05','2026-03-06',NULL);",
        ).unwrap();
        db.0.execute_batch(PERSONAL_SCHEMA).unwrap();
        db.0.execute("INSERT INTO preview_personal_events VALUES (1,'Personal event','2026-03-05','2026-03-06','','',1,'UTC','{\"frequency\":\"none\"}')", []).unwrap();
        let sources = db.calendar_sources().unwrap();
        assert_eq!(
            sources
                .iter()
                .map(|source| (source.id.as_str(), source.visible_by_default))
                .collect::<Vec<_>>(),
            [
                ("local", true),
                ("outlook:1", true),
                ("outlook:2", false),
                ("outlook:4", true)
            ]
        );
        assert_eq!(sources[2].account.as_deref(), Some("work@example.test"));
        let events = db
            .display_events(Some("2026-03-01"), Some("2026-04-01"))
            .unwrap();
        assert_eq!(
            events
                .iter()
                .map(|event| (event.id, event.calendar_id.as_str(), event.editable))
                .collect::<Vec<_>>(),
            [
                (-1, "local", true),
                (1, "outlook:1", false),
                (2, "outlook:2", false),
                (4, "local", true)
            ]
        );
        let ics = db.export_calendar_ics().unwrap();
        for title in ["Work event", "Local event", "Personal event"] {
            assert!(ics.contains(&format!("SUMMARY:{title}")));
        }
        assert!(!ics.contains("Travel event"));
        assert!(!ics.contains("Removed event"));
    }
}
