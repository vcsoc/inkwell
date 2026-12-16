//! Direct, conditional Graph writes for events already linked by the Outlook calendar cache.
use chrono::{DateTime, Datelike, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use inkwell_tauri::calendar::{EventFields, Frequency, Weekday};
use reqwest::{Method, StatusCode, Url, blocking::Client};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{io::Read, time::Duration};

const CONFLICT: &str =
    "This Outlook event, account, or calendar changed. Refresh before trying again.";
const READ_ONLY: &str = "This Outlook calendar is unavailable or read-only. No change was made.";
const VERIFY: &str = "Could not verify the current Outlook event. Refresh before trying again.";
const UNSUPPORTED: &str = "This Outlook event cannot be safely changed here. Manage it in Outlook.";
const BAD_FIELDS: &str =
    "Enter a valid title, start, end, and time zone within the calendar field limits.";
const RECURRENCE: &str =
    "This repeat pattern cannot be represented safely in Outlook. Manage it in Outlook.";
const UNCERTAIN: &str =
    "Outlook did not confirm the change. Refresh before trying again; it may have been applied.";
const CACHE_FAILED: &str = "Outlook confirmed the change, but the local calendar cache could not be updated. Check Outlook before trying again.";
const PREFER: &str =
    "IdType=\"ImmutableId\", outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"";

/// Round-trip with the event shown to the editor; never derive it solely from its SQLite ID at save time.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Identity {
    pub row_id: i64,
    pub account_id: i64,
    pub account_email: String,
    pub calendar_id: i64,
    pub remote_calendar_id: String,
    pub remote_event_id: String,
}

const TARGET: &str = "FROM events e JOIN outlook_calendars c
   ON c.id=e.provider_calendar_id AND c.account_id=e.provider_account_id
   JOIN accounts a ON a.id=e.provider_account_id AND a.provider='microsoft'
   WHERE e.id=?1 AND c.can_edit=1 AND c.selected=1 AND c.removed=0
     AND length(trim(e.provider_event_id))>0 AND length(trim(c.remote_id))>0
     AND NOT EXISTS (SELECT 1 FROM provider_jobs j WHERE j.account_id=a.id
       AND j.resource_type='event' AND j.resource_id=e.id AND j.state IN ('pending','running','failed'))";

fn snapshot(db: &Connection, id: i64) -> rusqlite::Result<Option<(Identity, EventFields)>> {
    let row = db
        .query_row(
            &format!(
                "SELECT a.id,a.email,c.id,c.remote_id,e.provider_event_id,
            e.title,e.start,e.end,e.location,e.notes,e.all_day,e.timezone,e.recurrence {TARGET}"
            ),
            [id],
            |r| {
                Ok((
                    Identity {
                        row_id: id,
                        account_id: r.get(0)?,
                        account_email: r.get(1)?,
                        calendar_id: r.get(2)?,
                        remote_calendar_id: r.get(3)?,
                        remote_event_id: r.get(4)?,
                    },
                    EventFields {
                        title: r.get(5)?,
                        start: r.get(6)?,
                        end: r.get(7)?,
                        location: r.get(8)?,
                        notes: r.get(9)?,
                        all_day: r.get(10)?,
                        timezone: r.get(11)?,
                        recurrence: Default::default(),
                    },
                    r.get::<_, String>(12)?,
                ))
            },
        )
        .optional()?;
    Ok(row.and_then(|(identity, mut fields, recurrence)| {
        fields.recurrence = serde_json::from_str(&recurrence).ok()?;
        valid_segment(&identity.remote_calendar_id).then_some(())?;
        valid_segment(&identity.remote_event_id).then_some(())?;
        Some((identity, fields))
    }))
}

pub fn identity(db: &Connection, row_id: i64) -> rusqlite::Result<Option<Identity>> {
    Ok(snapshot(db, row_id)?.and_then(|(identity, fields)| {
        (fields.recurrence.frequency == Frequency::None).then_some(identity)
    }))
}

fn check_snapshot(db: &Connection, identity: &Identity, prior: &EventFields) -> Result<(), String> {
    let (actual, cached) = snapshot(db, identity.row_id)
        .map_err(|_| "Could not check the local Outlook calendar cache.")?
        .ok_or(READ_ONLY)?;
    if &actual != identity || &cached != prior {
        return Err(CONFLICT.into());
    }
    Ok(())
}

/// `authorize` must refresh auth for the exact account and require the actual Outlook grant
/// `Calendars.ReadWrite` (not a requested/default scope). Its client must disable redirects.
/// A confirmed Graph write updates the cache atomically without generating legacy jobs.
pub fn write(
    db: &Connection,
    identity: &Identity,
    prior: &EventFields,
    replacement: Option<&EventFields>,
    authorize: impl FnOnce(i64) -> Result<(Client, String), String>,
) -> Result<(), String> {
    run(db, identity, prior, replacement, || {
        let (http, access_token) = authorize(identity.account_id)?;
        Ok(Graph { http, access_token })
    })
}

fn run<T: Transport>(
    db: &Connection,
    identity: &Identity,
    prior: &EventFields,
    replacement: Option<&EventFields>,
    authorize: impl FnOnce() -> Result<T, String>,
) -> Result<(), String> {
    check_snapshot(db, identity, prior)?;
    if prior.recurrence.frequency != Frequency::None {
        return Err(UNSUPPORTED.into());
    }
    if let Some(fields) = replacement {
        validate(fields)?;
    }
    let graph = authorize()?;
    let calendar = scoped_url(identity, false)?;
    let event = scoped_url(identity, true)?;
    let mut lookup = calendar;
    lookup
        .query_pairs_mut()
        .append_pair("$select", "id,canEdit");
    let remote_calendar = get(&graph, lookup)?;
    if remote_calendar["id"].as_str() != Some(&identity.remote_calendar_id)
        || remote_calendar["canEdit"].as_bool() != Some(true)
    {
        return Err(READ_ONLY.into());
    }
    let mut lookup = event.clone();
    lookup.query_pairs_mut().append_pair("$select", "id,changeKey,type,subject,start,end,location,locations,body,isAllDay,originalStartTimeZone,originalEndTimeZone,isCancelled,isOrganizer,isOnlineMeeting");
    let current = get(&graph, lookup)?;
    if current["id"].as_str() != Some(&identity.remote_event_id) {
        return Err(CONFLICT.into());
    }
    if !matches!(
        current["type"].as_str(),
        Some("singleInstance" | "occurrence" | "exception")
    ) || current["isOrganizer"].as_bool() != Some(true)
        || current["isCancelled"].as_bool() != Some(false)
    {
        return Err(UNSUPPORTED.into());
    }
    verify_current(&current, prior)?;
    let etag = etag(&current)?;
    let body = replacement
        .map(|fields| patch(&current, prior, fields))
        .transpose()?;
    if body.as_ref().is_some_and(Map::is_empty) {
        return Ok(());
    }
    // Recheck after OAuth/network I/O and immediately before the conditional, scoped write.
    check_snapshot(db, identity, prior)?;
    let (method, status) = if body.is_some() {
        (Method::PATCH, StatusCode::OK)
    } else {
        (Method::DELETE, StatusCode::NO_CONTENT)
    };
    let body = body.map(Value::Object);
    let reply = graph.request(method, event, Some(etag), body.as_ref())?;
    if reply.status != status {
        return Err(http_error(reply.status, true).into());
    }
    let confirmed = if let Some(fields) = replacement {
        let reply = reply
            .json
            .filter(|v| v["id"].as_str() == Some(&identity.remote_event_id))
            .ok_or(UNCERTAIN)?;
        let mut confirmed = project(&reply).map_err(|_| CACHE_FAILED)?;
        confirmed.timezone = if confirmed.all_day {
            "UTC".into()
        } else {
            fields.timezone.clone()
        };
        if fields.recurrence.frequency != Frequency::None {
            let expected = body
                .as_ref()
                .and_then(|doc| doc.get("recurrence"))
                .ok_or(CACHE_FAILED)?;
            if reply["type"].as_str() != Some("seriesMaster")
                || !contains_fields(&reply["recurrence"], expected)
            {
                return Err(CACHE_FAILED.into());
            }
            confirmed.recurrence = fields.recurrence.clone();
        } else if !matches!(
            reply["type"].as_str(),
            Some("singleInstance" | "occurrence" | "exception")
        ) {
            return Err(CACHE_FAILED.into());
        }
        Some(confirmed)
    } else {
        None
    };
    update_cache(db, identity, prior, confirmed.as_ref()).map_err(|_| CACHE_FAILED.into())
}

fn contains_fields(actual: &Value, expected: &Value) -> bool {
    match expected {
        Value::Object(fields) => fields
            .iter()
            .all(|(key, value)| contains_fields(&actual[key], value)),
        Value::Array(values) => actual
            .as_array()
            .is_some_and(|a| a.len() == values.len() && values.iter().all(|v| a.contains(v))),
        _ => actual == expected,
    }
}

fn update_cache(
    db: &Connection,
    identity: &Identity,
    prior: &EventFields,
    confirmed: Option<&EventFields>,
) -> Result<(), String> {
    let db_error = |_| CACHE_FAILED.to_owned();
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_error)?;
    check_snapshot(&tx, identity, prior)?;
    let guard = tx.execute("INSERT OR IGNORE INTO settings(key,value) VALUES('provider_calendar_pull','native-confirmed-write')", []).map_err(db_error)?;
    let updated = if let Some(fields) = confirmed {
        let recurrence = serde_json::to_string(&fields.recurrence).map_err(|_| CACHE_FAILED)?;
        tx.execute("UPDATE events SET title=?,start=?,end=?,location=?,notes=?,all_day=?,timezone=?,recurrence=? WHERE id=?",
            params![fields.title, fields.start, fields.end, fields.location, fields.notes, fields.all_day, fields.timezone, recurrence, identity.row_id])
            .map_err(db_error)?
    } else {
        let updated = tx
            .execute("DELETE FROM events WHERE id=?", [identity.row_id])
            .map_err(db_error)?;
        tx.execute("DELETE FROM settings WHERE (key LIKE 'calendar-import:%' OR key LIKE 'calendar-reminder:%')
            AND CASE WHEN json_valid(value) THEN json_extract(value,'$.event_id') END=?", [identity.row_id]).map_err(db_error)?;
        updated
    };
    if updated != 1 {
        return Err(CACHE_FAILED.into());
    }
    if guard != 0 {
        tx.execute(
            "DELETE FROM settings WHERE key='provider_calendar_pull'",
            [],
        )
        .map_err(db_error)?;
    }
    tx.commit().map_err(db_error)
}

fn valid_segment(id: &str) -> bool {
    !id.is_empty()
        && !matches!(id, "." | "..")
        && id.len() <= 2048
        && !id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
}

fn scoped_url(identity: &Identity, event: bool) -> Result<Url, String> {
    if !valid_segment(&identity.remote_calendar_id) || !valid_segment(&identity.remote_event_id) {
        return Err(CONFLICT.into());
    }
    let mut url =
        Url::parse("https://graph.microsoft.com/v1.0/me/calendars").expect("constant URL");
    let mut path = url.path_segments_mut().expect("URL supports segments");
    path.push(&identity.remote_calendar_id);
    if event {
        path.push("events").push(&identity.remote_event_id);
    }
    drop(path);
    Ok(url)
}

struct Reply {
    status: StatusCode,
    json: Option<Value>,
}

trait Transport {
    fn request(
        &self,
        method: Method,
        url: Url,
        etag: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Reply, String>;
}

struct Graph {
    http: Client,
    access_token: String,
}

impl Transport for Graph {
    fn request(
        &self,
        method: Method,
        url: Url,
        etag: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Reply, String> {
        let failure = if method == Method::GET {
            VERIFY
        } else {
            UNCERTAIN
        };
        let mut request = self
            .http
            .request(method, url.clone())
            .timeout(Duration::from_secs(25))
            .bearer_auth(&self.access_token)
            .header("Prefer", PREFER);
        if let Some(etag) = etag {
            request = request.header("If-Match", etag);
        }
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().map_err(|_| failure)?;
        if response.url() != &url {
            return Err(failure.into());
        }
        let status = response.status();
        // Never read or disclose provider error bodies; bound successful JSON as well.
        let json = if status == StatusCode::OK {
            let mut data = Vec::new();
            let limit: u64 = 2 * 1024 * 1024;
            response
                .take(limit + 1)
                .read_to_end(&mut data)
                .map_err(|_| failure)?;
            if data.len() as u64 > limit {
                return Err(failure.into());
            }
            serde_json::from_slice(&data).ok()
        } else {
            None
        };
        Ok(Reply { status, json })
    }
}

fn get(graph: &impl Transport, url: Url) -> Result<Value, String> {
    let reply = graph.request(Method::GET, url, None, None)?;
    if reply.status != StatusCode::OK {
        return Err(http_error(reply.status, false).into());
    }
    reply.json.ok_or_else(|| VERIFY.into())
}

fn http_error(status: StatusCode, writing: bool) -> &'static str {
    match status.as_u16() {
        401 => "Microsoft authorization expired. Reconnect Outlook and try again.",
        403 => {
            "Outlook denied calendar access. Check calendar permissions and Microsoft calendar write consent."
        }
        404 | 409 | 410 | 412 | 428 => CONFLICT,
        429 => "Outlook is rate limiting calendar requests. Wait and refresh before trying again.",
        400 | 422 if writing => {
            "Outlook rejected this event change. Check its dates and recurrence in Outlook."
        }
        _ if writing => UNCERTAIN,
        _ => VERIFY,
    }
}

fn etag(current: &Value) -> Result<&str, String> {
    let raw = current["@odata.etag"].as_str().ok_or(VERIFY)?;
    let tag = raw.strip_prefix("W/").unwrap_or(raw);
    if tag.len() > 2
        && tag.starts_with('"')
        && tag.ends_with('"')
        && tag[1..tag.len() - 1]
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"')
    {
        Ok(raw)
    } else {
        Err(VERIFY.into())
    }
}

fn stamp(raw: &Value) -> Option<DateTime<Utc>> {
    let date = raw["dateTime"].as_str()?;
    if raw["timeZone"].as_str()? != "UTC" {
        return None;
    }
    if let Ok(value) = date.parse::<DateTime<Utc>>() {
        return Some(value);
    }
    NaiveDateTime::parse_from_str(date, "%Y-%m-%dT%H:%M:%S%.f")
        .ok()
        .map(|t| t.and_utc())
}

fn original_zone(current: &Value, key: &str) -> Result<Tz, String> {
    current[key]
        .as_str()
        .and_then(|zone| zone.parse().ok())
        .ok_or_else(|| UNSUPPORTED.into())
}

fn project(current: &Value) -> Result<EventFields, String> {
    let all_day = current["isAllDay"].as_bool().ok_or(VERIFY)?;
    let mut first = stamp(&current["start"]).ok_or(VERIFY)?;
    let mut last = stamp(&current["end"]).ok_or(VERIFY)?;
    if all_day {
        let first_zone = original_zone(current, "originalStartTimeZone")?;
        let last_zone = original_zone(current, "originalEndTimeZone")?;
        first = first
            .with_timezone(&first_zone)
            .date_naive()
            .and_time(NaiveTime::MIN)
            .and_utc();
        last = last
            .with_timezone(&last_zone)
            .date_naive()
            .and_time(NaiveTime::MIN)
            .and_utc();
    }
    let title = match current.get("subject").ok_or(VERIFY)? {
        Value::Null => "(Untitled event)",
        Value::String(title) if title.is_empty() => "(Untitled event)",
        Value::String(title) => title,
        _ => return Err(VERIFY.into()),
    };
    let location = match current.get("location").ok_or(VERIFY)? {
        Value::Null => "",
        value => value["displayName"].as_str().ok_or(VERIFY)?,
    };
    let body = &current["body"];
    let notes = if body.is_null() && current.get("body").is_some() {
        ""
    } else if body["contentType"]
        .as_str()
        .is_some_and(|v| v.eq_ignore_ascii_case("text"))
    {
        body["content"].as_str().ok_or(VERIFY)?
    } else {
        return Err(VERIFY.into());
    };
    Ok(EventFields {
        title: title.into(),
        start: first.to_rfc3339(),
        end: last.to_rfc3339(),
        location: location.into(),
        notes: notes.into(),
        all_day,
        timezone: "UTC".into(),
        recurrence: Default::default(),
    })
}

fn verify_current(current: &Value, prior: &EventFields) -> Result<(), String> {
    let current = project(current)?;
    // The archived Python cache stores microsecond precision and normalizes timestamps to UTC.
    let micros = |stamp: &str| {
        stamp
            .parse::<DateTime<Utc>>()
            .ok()
            .map(|t| t.timestamp_micros())
    };
    if current.all_day != prior.all_day
        || current.title != prior.title
        || current.location != prior.location
        || current.notes != prior.notes
        || micros(&prior.start) != micros(&current.start)
        || micros(&prior.end) != micros(&current.end)
    {
        return Err(CONFLICT.into());
    }
    Ok(())
}

fn validate(fields: &EventFields) -> Result<(DateTime<Utc>, DateTime<Utc>, Tz), String> {
    let start = fields
        .start
        .parse::<DateTime<Utc>>()
        .map_err(|_| BAD_FIELDS)?;
    let end = fields
        .end
        .parse::<DateTime<Utc>>()
        .map_err(|_| BAD_FIELDS)?;
    let zone = fields.timezone.parse::<Tz>().map_err(|_| BAD_FIELDS)?;
    if fields.title.trim().is_empty()
        || fields.title.chars().count() > 200
        || fields.location.chars().count() > 500
        || fields.notes.chars().count() > 10000
        || end <= start
        || !(1..=9999).contains(&start.year())
        || !(1..=9999).contains(&end.year())
        || (fields.all_day && (start.time() != NaiveTime::MIN || end.time() != NaiveTime::MIN))
    {
        return Err(BAD_FIELDS.into());
    }
    fields
        .recurrence
        .validate(start, &fields.timezone, fields.all_day)
        .map_err(|_| RECURRENCE)?;
    Ok((start, end, zone))
}

fn patch(
    current: &Value,
    prior: &EventFields,
    fields: &EventFields,
) -> Result<Map<String, Value>, String> {
    let (start, end, mut zone) = validate(fields)?;
    let mut patch = Map::new();
    if fields.title != prior.title {
        patch.insert("subject".into(), json!(fields.title.trim()));
    }
    if fields.notes != prior.notes {
        if current["isOnlineMeeting"].as_bool() != Some(false) {
            return Err(UNSUPPORTED.into());
        }
        patch.insert(
            "body".into(),
            json!({"contentType":"text","content":fields.notes}),
        );
    }
    if fields.location != prior.location {
        let locations = current["locations"].as_array().ok_or(VERIFY)?;
        let location = &current["location"];
        // Updating displayName replaces the provider location, including structured data.
        if locations.len() > 1
            || ["locationEmailAddress", "locationUri", "uniqueId"]
                .iter()
                .any(|key| {
                    location[*key]
                        .as_str()
                        .is_some_and(|v| !v.is_empty() && v != prior.location)
                })
            || location["address"].as_object().is_some_and(|a| {
                a.values()
                    .any(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            })
            || location["coordinates"]
                .as_object()
                .is_some_and(|c| c.values().any(Value::is_number))
        {
            return Err(UNSUPPORTED.into());
        }
        patch.insert("location".into(), json!({"displayName":fields.location}));
    }
    if fields.all_day {
        zone = if prior.all_day {
            let start_zone = original_zone(current, "originalStartTimeZone")?;
            if start_zone != original_zone(current, "originalEndTimeZone")? {
                return Err(UNSUPPORTED.into());
            }
            start_zone
        } else {
            chrono_tz::UTC
        };
    }
    let dates_changed = prior.start.parse::<DateTime<Utc>>().ok() != Some(start)
        || prior.end.parse::<DateTime<Utc>>().ok() != Some(end)
        || prior.all_day != fields.all_day
        || prior.timezone != fields.timezone;
    if dates_changed || fields.recurrence.frequency != Frequency::None {
        let date = |instant: DateTime<Utc>| -> Result<Value, String> {
            let wall = if fields.all_day {
                instant.naive_utc()
            } else {
                instant.with_timezone(&zone).naive_local()
            };
            if zone.from_local_datetime(&wall).single().is_none() {
                return Err(BAD_FIELDS.into());
            }
            Ok(
                json!({"dateTime":wall.format("%Y-%m-%dT%H:%M:%S%.f").to_string(),"timeZone":zone.name()}),
            )
        };
        patch.insert("start".into(), date(start)?);
        patch.insert("end".into(), date(end)?);
        if prior.all_day != fields.all_day {
            patch.insert("isAllDay".into(), json!(fields.all_day));
        }
    }
    if fields.recurrence.frequency != Frequency::None {
        if current["type"].as_str() != Some("singleInstance") {
            return Err(RECURRENCE.into());
        }
        patch.insert("recurrence".into(), recurrence(fields, start, end, zone)?);
    }
    Ok(patch)
}

fn recurrence(
    fields: &EventFields,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    zone: Tz,
) -> Result<Value, String> {
    // Limit to patterns with known parity: local rules skip invalid dates/DST gaps,
    // while Graph can adjust them. A weekly rule must include the original start.
    if zone != chrono_tz::UTC {
        return Err(RECURRENCE.into());
    }
    let rec = &fields.recurrence;
    use Weekday::*;
    let week = [
        (Mo, "monday"),
        (Tu, "tuesday"),
        (We, "wednesday"),
        (Th, "thursday"),
        (Fr, "friday"),
        (Sa, "saturday"),
        (Su, "sunday"),
    ];
    let base = week[start.weekday().num_days_from_monday() as usize];
    let mut pattern = json!({"interval":rec.interval});
    pattern["type"] = json!(match rec.frequency {
        Frequency::Daily => "daily",
        Frequency::Weekly => {
            if !rec.weekdays.is_empty() && !rec.weekdays.contains(&base.0) {
                return Err(RECURRENCE.into());
            }
            let days: Vec<_> = if rec.weekdays.is_empty() {
                vec![base.1]
            } else {
                week.into_iter()
                    .filter(|(day, _)| rec.weekdays.contains(day))
                    .map(|(_, name)| name)
                    .collect()
            };
            pattern["daysOfWeek"] = json!(days);
            pattern["firstDayOfWeek"] = json!("monday");
            "weekly"
        }
        Frequency::Monthly if rec.ordinal.is_some() => {
            let index = match rec.ordinal {
                Some(1) => "first",
                Some(2) => "second",
                Some(3) => "third",
                Some(4) => "fourth",
                Some(-1) => "last",
                _ => return Err(RECURRENCE.into()), // Graph has no fifth index.
            };
            pattern["index"] = json!(index);
            pattern["daysOfWeek"] = json!([base.1]);
            "relativeMonthly"
        }
        Frequency::Monthly if start.day() <= 28 => {
            pattern["dayOfMonth"] = json!(start.day());
            "absoluteMonthly"
        }
        Frequency::Yearly if !(start.month() == 2 && start.day() == 29) => {
            pattern["dayOfMonth"] = json!(start.day());
            pattern["month"] = json!(start.month());
            "absoluteYearly"
        }
        _ => return Err(RECURRENCE.into()),
    });
    let instances = rec
        .occurrences(start, end, "UTC", fields.all_day)
        .ok_or(RECURRENCE)?;
    if instances.first().map(|(when, _)| *when) != Some(start)
        || instances.iter().any(|(_, finish)| finish.year() > 9999)
    {
        return Err(RECURRENCE.into());
    }
    Ok(
        json!({"pattern":pattern,"range":{"type":"numbered","startDate":start.date_naive().to_string(),
        "numberOfOccurrences":instances.len(),"recurrenceTimeZone":"UTC"}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque};

    fn fields() -> EventFields {
        EventFields {
            title: "Original".into(),
            start: "2026-09-07T09:00:00+00:00".into(),
            end: "2026-09-07T10:00:00+00:00".into(),
            location: String::new(),
            notes: "Keep notes".into(),
            all_day: false,
            timezone: "UTC".into(),
            recurrence: Default::default(),
        }
    }

    fn fixture() -> (Connection, Identity, EventFields) {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE accounts(id INTEGER, email TEXT, provider TEXT);
            CREATE TABLE outlook_calendars(id INTEGER, account_id INTEGER, remote_id TEXT, can_edit INTEGER, selected INTEGER, removed INTEGER);
            CREATE TABLE events(id INTEGER, provider_account_id INTEGER, provider_calendar_id INTEGER, provider_event_id TEXT,
                title TEXT, start TEXT, end TEXT, location TEXT, notes TEXT, all_day INTEGER, timezone TEXT, recurrence TEXT);
            CREATE TABLE provider_jobs(account_id INTEGER, resource_type TEXT, resource_id INTEGER, state TEXT);
            CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
            CREATE TRIGGER legacy_update AFTER UPDATE ON events WHEN NOT EXISTS
              (SELECT 1 FROM settings WHERE key='provider_calendar_pull') BEGIN
              INSERT INTO provider_jobs VALUES(NEW.provider_account_id,'event',NEW.id,'pending'); END;
            CREATE TRIGGER legacy_delete AFTER DELETE ON events WHEN NOT EXISTS
              (SELECT 1 FROM settings WHERE key='provider_calendar_pull') BEGIN
              INSERT INTO provider_jobs VALUES(OLD.provider_account_id,'event',OLD.id,'pending'); END;
            INSERT INTO settings VALUES('calendar-reminder:3','{\"event_id\":3}');
            INSERT INTO accounts VALUES (1, 'linked@example.test', 'microsoft');
            INSERT INTO outlook_calendars VALUES (2, 1, 'calendar/a?b', 1, 1, 0);").unwrap();
        let prior = fields();
        db.execute(
            "INSERT INTO events VALUES(3,1,2,'event/a%2F#b',?,?,?,?,?,?,?,'{}')",
            params![
                prior.title,
                prior.start,
                prior.end,
                prior.location,
                prior.notes,
                prior.all_day,
                prior.timezone
            ],
        )
        .unwrap();
        let id = identity(&db, 3).unwrap().unwrap();
        (db, id, prior)
    }

    fn remote() -> Value {
        json!({"id":"event/a%2F#b","@odata.etag":"W/\"version1\"", "type":"singleInstance",
            "isOrganizer":true,"isCancelled":false,"isOnlineMeeting":false,"isAllDay":false,
            "subject":"Original","body":{"contentType":"text","content":"Keep notes"},
            "location":{"displayName":""},"locations":[],
            "start":{"dateTime":"2026-09-07T09:00:00.0000000","timeZone":"UTC"},
            "end":{"dateTime":"2026-09-07T10:00:00.0000000","timeZone":"UTC"}})
    }

    type Request = (Method, Url, Option<String>, Option<Value>);
    struct Fake {
        replies: RefCell<VecDeque<Reply>>,
        requests: RefCell<Vec<Request>>,
    }
    impl Fake {
        fn new(event: Value, status: StatusCode, body: Option<Value>) -> Self {
            Self {
                replies: RefCell::new(VecDeque::from([
                    Reply {
                        status: StatusCode::OK,
                        json: Some(json!({"id":"calendar/a?b","canEdit":true})),
                    },
                    Reply {
                        status: StatusCode::OK,
                        json: Some(event),
                    },
                    Reply { status, json: body },
                ])),
                requests: RefCell::new(Vec::new()),
            }
        }
    }
    impl Transport for &Fake {
        fn request(
            &self,
            method: Method,
            url: Url,
            etag: Option<&str>,
            body: Option<&Value>,
        ) -> Result<Reply, String> {
            self.requests
                .borrow_mut()
                .push((method, url, etag.map(str::to_owned), body.cloned()));
            self.replies
                .borrow_mut()
                .pop_front()
                .ok_or_else(|| "Unexpected HTTP request".into())
        }
    }

    #[test]
    fn patch_uses_scoped_identity_conditional_header_and_changed_fields_only() {
        let (db, id, prior) = fixture();
        let mut saved = remote();
        saved["subject"] = json!("New");
        let fake = Fake::new(remote(), StatusCode::OK, Some(saved));
        let edit = EventFields {
            title: " New ".into(),
            ..prior.clone()
        };
        run(&db, &id, &prior, Some(&edit), || Ok(&fake)).unwrap();
        let calls = fake.requests.borrow();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].1.path(), "/v1.0/me/calendars/calendar%2Fa%3Fb");
        assert_eq!(
            calls[2].1.as_str(),
            "https://graph.microsoft.com/v1.0/me/calendars/calendar%2Fa%3Fb/events/event%2Fa%252F%23b"
        );
        assert_eq!(calls[2].0, Method::PATCH);
        assert_eq!(calls[2].2.as_deref(), Some("W/\"version1\""));
        assert_eq!(calls[2].3, Some(json!({"subject":"New"})));
        assert_eq!(snapshot(&db, id.row_id).unwrap().unwrap().1.title, "New");
        assert_eq!(
            db.query_row("SELECT count(*) FROM provider_jobs", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM settings WHERE key='provider_calendar_pull'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn stale_or_unwritable_rows_and_missing_grant_do_not_reach_graph() {
        let (db, id, prior) = fixture();
        let mut stale = id.clone();
        stale.remote_event_id = "another-event".into();
        for (key, prior) in [
            (&stale, prior.clone()),
            (
                &id,
                EventFields {
                    title: "stale title".into(),
                    ..prior.clone()
                },
            ),
        ] {
            assert_eq!(
                run::<&Fake>(&db, key, &prior, None, || panic!("must not authorize")),
                Err(CONFLICT.into())
            );
        }
        assert_eq!(
            write(&db, &id, &prior, None, |account| {
                assert_eq!(account, 1);
                Err("Missing granted Calendars.ReadWrite".into())
            }),
            Err("Missing granted Calendars.ReadWrite".into())
        );
        db.execute("INSERT INTO provider_jobs VALUES(1,'event',3,'failed')", [])
            .unwrap();
        assert!(identity(&db, 3).unwrap().is_none());
        assert!(run::<&Fake>(&db, &id, &prior, None, || panic!("must not authorize")).is_err());
        db.execute("DELETE FROM provider_jobs", []).unwrap();
        for query in [
            "UPDATE outlook_calendars SET can_edit=0",
            "UPDATE outlook_calendars SET can_edit=1,account_id=2",
        ] {
            db.execute(query, []).unwrap();
            assert!(identity(&db, 3).unwrap().is_none());
        }
    }

    #[test]
    fn graph_readonly_missing_version_and_remote_conflicts_never_mutate() {
        let (db, id, prior) = fixture();
        let mut changed = remote();
        changed["subject"] = json!("Newer Outlook title");
        let mut unversioned = remote();
        unversioned["@odata.etag"] = json!("*");
        let mut series = remote();
        series["type"] = json!("seriesMaster");
        for (event, error) in [
            (changed, CONFLICT),
            (unversioned, VERIFY),
            (series, UNSUPPORTED),
        ] {
            let graph = Fake::new(event, StatusCode::NO_CONTENT, None);
            assert_eq!(
                run(&db, &id, &prior, None, || Ok(&graph)),
                Err(error.into())
            );
            assert_eq!(graph.requests.borrow().len(), 2);
        }
        let graph = Fake::new(remote(), StatusCode::NO_CONTENT, None);
        graph.replies.borrow_mut()[0].json.as_mut().unwrap()["canEdit"] = json!(false);
        assert_eq!(
            run(&db, &id, &prior, None, || Ok(&graph)),
            Err(READ_ONLY.into())
        );
        assert_eq!(graph.requests.borrow().len(), 1);
    }

    #[test]
    fn delete_accepts_only_confirmed_success_and_suppresses_legacy_job() {
        for (status, expected) in [
            (StatusCode::NO_CONTENT, Ok(())),
            (StatusCode::NOT_FOUND, Err(CONFLICT.into())),
            (StatusCode::PRECONDITION_FAILED, Err(CONFLICT.into())),
            (StatusCode::ACCEPTED, Err(UNCERTAIN.into())),
            (StatusCode::INTERNAL_SERVER_ERROR, Err(UNCERTAIN.into())),
        ] {
            let (db, id, prior) = fixture();
            let graph = Fake::new(remote(), status, None);
            assert_eq!(run(&db, &id, &prior, None, || Ok(&graph)), expected);
            let requests = graph.requests.borrow();
            assert_eq!(requests.len(), 3);
            assert_eq!(requests[2].0, Method::DELETE);
            assert_eq!(requests[2].2.as_deref(), Some("W/\"version1\""));
            assert!(requests[2].3.is_none());
            assert_eq!(check_snapshot(&db, &id, &prior).is_ok(), expected.is_err());
            assert_eq!(
                db.query_row("SELECT count(*) FROM provider_jobs", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM settings", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                i64::from(expected.is_err())
            );
        }
    }

    #[test]
    fn recurring_occurrence_updates_do_not_rewrite_the_series() {
        let (db, id, prior) = fixture();
        let mut event = remote();
        event["type"] = json!("occurrence");
        let edit = EventFields {
            title: "Occurrence only".into(),
            ..prior.clone()
        };
        let mut saved = event.clone();
        saved["type"] = json!("exception");
        saved["subject"] = json!("Occurrence only");
        let graph = Fake::new(event.clone(), StatusCode::OK, Some(saved));
        run(&db, &id, &prior, Some(&edit), || Ok(&graph)).unwrap();
        assert_eq!(
            graph.requests.borrow()[2].3,
            Some(json!({"subject":"Occurrence only"}))
        );
        let (db, id, prior) = fixture();
        let mut edit = edit;
        edit.recurrence.frequency = Frequency::Daily;
        let graph = Fake::new(event, StatusCode::OK, None);
        assert_eq!(
            run(&db, &id, &prior, Some(&edit), || Ok(&graph)),
            Err(RECURRENCE.into())
        );
        assert_eq!(graph.requests.borrow().len(), 2);
    }

    #[test]
    fn recurrence_maps_local_bounded_weekly_pattern_and_rejects_nonmatching_start() {
        let prior = fields();
        let mut edit = prior.clone();
        edit.recurrence.frequency = Frequency::Weekly;
        edit.recurrence.weekdays = vec![Weekday::We, Weekday::Mo, Weekday::We];
        edit.recurrence.until = "2026-09-10".parse().ok();
        let body = patch(&remote(), &prior, &edit).unwrap();
        assert_eq!(
            body["recurrence"]["pattern"],
            json!({"type":"weekly","interval":1,
            "daysOfWeek":["monday","wednesday"],"firstDayOfWeek":"monday"})
        );
        assert_eq!(body["recurrence"]["range"]["numberOfOccurrences"], 2);
        edit.recurrence.weekdays = vec![Weekday::We];
        assert_eq!(patch(&remote(), &prior, &edit).unwrap_err(), RECURRENCE);
    }

    #[test]
    fn monthly_patterns_require_an_exact_graph_match() {
        let prior = fields();
        let mut edit = prior.clone();
        edit.recurrence.frequency = Frequency::Monthly;
        edit.recurrence.month_day = Some(7);
        let body = patch(&remote(), &prior, &edit).unwrap();
        assert_eq!(
            body["recurrence"]["pattern"],
            json!({"type":"absoluteMonthly","interval":1,"dayOfMonth":7})
        );
        edit.recurrence.month_day = Some(8);
        assert_eq!(patch(&remote(), &prior, &edit).unwrap_err(), RECURRENCE);
        edit.recurrence.month_day = None;
        edit.recurrence.weekdays = vec![Weekday::Mo];
        edit.recurrence.ordinal = Some(1);
        let body = patch(&remote(), &prior, &edit).unwrap();
        assert_eq!(
            body["recurrence"]["pattern"],
            json!({"type":"relativeMonthly","interval":1,"daysOfWeek":["monday"],"index":"first"})
        );
        edit.recurrence.ordinal = Some(-1);
        assert_eq!(patch(&remote(), &prior, &edit).unwrap_err(), RECURRENCE);
        edit.start = "2026-09-29T09:00:00Z".into();
        edit.end = "2026-09-29T10:00:00Z".into();
        edit.recurrence.weekdays = vec![Weekday::Tu];
        let body = patch(&remote(), &prior, &edit).unwrap();
        assert_eq!(body["recurrence"]["pattern"]["index"], "last");
        edit.recurrence.ordinal = Some(5);
        assert_eq!(patch(&remote(), &prior, &edit).unwrap_err(), RECURRENCE);
        edit.recurrence.ordinal = None;
        edit.recurrence.weekdays.clear();
        edit.recurrence.month_day = Some(29);
        assert_eq!(patch(&remote(), &prior, &edit).unwrap_err(), RECURRENCE);
    }

    #[test]
    fn confirmed_result_does_not_overwrite_a_newer_cache_snapshot() {
        let (db, id, prior) = fixture();
        db.execute(
            "INSERT INTO settings VALUES('provider_calendar_pull','original-guard')",
            [],
        )
        .unwrap();
        db.execute("UPDATE events SET title='Concurrent change' WHERE id=3", [])
            .unwrap();
        assert!(update_cache(&db, &id, &prior, None).is_err());
        assert_eq!(
            snapshot(&db, 3).unwrap().unwrap().1.title,
            "Concurrent change"
        );
        assert_eq!(
            db.query_row(
                "SELECT value FROM settings WHERE key='provider_calendar_pull'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "original-guard"
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM provider_jobs", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn patch_needs_confirmation_of_the_same_immutable_identity() {
        let (db, id, prior) = fixture();
        let edit = EventFields {
            title: "New".into(),
            ..prior.clone()
        };
        for body in [None, Some(json!({"id":"another event"}))] {
            let graph = Fake::new(remote(), StatusCode::OK, body);
            assert_eq!(
                run(&db, &id, &prior, Some(&edit), || Ok(&graph)),
                Err(UNCERTAIN.into())
            );
            assert_eq!(graph.requests.borrow().len(), 3);
            assert!(check_snapshot(&db, &id, &prior).is_ok());
        }
    }
}
