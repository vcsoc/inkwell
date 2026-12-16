use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

static PASSES: Mutex<VecDeque<Value>> = Mutex::new(VecDeque::new());
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn record_pass(job: &crate::InboxJob) {
    if let Ok(mut history) = PASSES.lock() {
        if history.len() >= 30 {
            history.pop_front();
        }
        history.push_back(
            json!({"time":now(),"pages":job.pages,"added":job.inserted,"errors":job.errors.len()}),
        );
    }
}
fn mail(path: &Path) -> rusqlite::Result<Value> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.pragma_update(None, "trusted_schema", false)?;
    if db.pragma_query_value::<i64, _>(None, "user_version", |r| r.get(0))? != inkwell_tauri::SCHEMA
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let (total,unread,starred):(i64,i64,i64)=db.query_row("SELECT count(*),count(*) FILTER (WHERE unread=1),count(*) FILTER (WHERE starred=1) FROM messages",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let mut query = db.prepare("WITH RECURSIVE days(day) AS (SELECT date('now','localtime','-13 days') UNION ALL SELECT date(day,'+1 day') FROM days WHERE day<date('now','localtime')), volume AS (SELECT date(date,'localtime') day,count(*) amount,sum(unread) unread FROM messages WHERE folder NOT IN ('sent','drafts') AND date>=date('now','-15 days') GROUP BY 1) SELECT days.day,coalesce(amount,0),coalesce(unread,0) FROM days LEFT JOIN volume USING(day) ORDER BY days.day")?;
    let days=query.query_map([],|r| Ok(json!({"day":r.get::<_,String>(0)?,"amount":r.get::<_,i64>(1)?,"unread":r.get::<_,i64>(2)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"total":total,"unread":unread,"starred":starred,"days":days}))
}
fn process() -> Value {
    let mut tasks = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc/self/task") {
        for entry in entries.flatten() {
            if let Ok(stat) = std::fs::read_to_string(entry.path().join("stat"))
                && let Some((left, right)) = stat.rsplit_once(") ")
                && let Some((id, name)) = left.split_once(" (")
            {
                let state = match right.chars().next() {
                    Some('R') => "Running",
                    Some('S') => "Sleeping",
                    Some('D') => "Waiting",
                    Some('T') => "Stopped",
                    _ => "Other",
                };
                tasks.push(json!({"id":id,"name":name,"state":state}));
            }
        }
    }
    let memory = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|l| {
                l.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        });
    json!({"id":std::process::id(),"memory":memory,"threads":tasks})
}
#[tauri::command]
pub async fn dashboard() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let path=inkwell_tauri::workspace_database().ok_or("No workspace available.")?;
        let history=PASSES.lock().map_err(|_|"Sync history unavailable.")?.clone();
        Ok(json!({"time":now(),"mail":mail(&path).map_err(|_|"Cannot read mailbox statistics.")?,"rules":crate::mail_rules::telemetry(&path)?,"process":process(),"sync":crate::inbox_job_status(),"history":history,"assistant":crate::assistant::activity()?,"classifier":crate::assistant_categories::activity()}))
    }).await.map_err(|_|"Metrics worker stopped.".to_owned())?
}
#[cfg(test)]
mod tests {
    #[test]
    fn counts_only_local_aggregates() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = rusqlite::Connection::open(file.path()).unwrap();
        db.execute_batch("PRAGMA user_version=22; CREATE TABLE messages(folder TEXT, date TEXT, unread INTEGER, starred INTEGER); INSERT INTO messages VALUES ('inbox',datetime('now'),1,0),('drafts',datetime('now'),0,1);").unwrap();
        let info = super::mail(file.path()).unwrap();
        assert_eq!(info["total"], 2);
        assert_eq!(info["days"][13]["amount"], 1);
    }
}
