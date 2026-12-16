use crate::outlook_mail_write::{OutlookMailAction, OutlookMailStatus, apply_outlook_mail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const DB_ERROR: &str = "Could not access email rules. Refresh and try again.";
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS native_mail_rules(
 id INTEGER PRIMARY KEY AUTOINCREMENT, revision INTEGER NOT NULL, config TEXT NOT NULL, since INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS native_rule_jobs(
 id INTEGER PRIMARY KEY AUTOINCREMENT, rule_id INTEGER NOT NULL, revision INTEGER NOT NULL,
 message_id INTEGER NOT NULL, remote_key TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'pending', started INTEGER, error TEXT,
 UNIQUE(rule_id,remote_key));";

const METRICS: &str = "CREATE TABLE IF NOT EXISTS native_rule_metrics(
 rule_id INTEGER PRIMARY KEY, last_run INTEGER NOT NULL, matched INTEGER NOT NULL,
 changed INTEGER NOT NULL, failed INTEGER NOT NULL)";

// Only live manual checks are process-local: a restart cannot leave a rule running.
// Never hold this lock across database or provider calls.
type Active = HashMap<PathBuf, HashMap<i64, usize>>;
static ACTIVE: LazyLock<Mutex<Active>> = LazyLock::new(Mutex::default);
struct Checking<'a>(&'a Path, &'a [Rule]);
impl<'a> Checking<'a> {
    fn start(path: &'a Path, rules: &'a [Rule]) -> Self {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        let counts = active.entry(path.to_owned()).or_default();
        for id in rules.iter().filter_map(|r| r.id) {
            *counts.entry(id).or_default() += 1;
        }
        Self(path, rules)
    }
}
impl Drop for Checking<'_> {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(counts) = active.get_mut(self.0) {
            for id in self.1.iter().filter_map(|r| r.id) {
                if let Some(n) = counts.get_mut(&id) {
                    *n -= 1;
                }
            }
            counts.retain(|_, n| *n > 0);
            if counts.is_empty() {
                active.remove(self.0);
            }
        }
    }
}

// Best effort inside an existing write transaction. A missing or damaged metrics
// table must not prevent delivery or cause a confirmed operation to be retried.
fn record(db: &Connection, id: i64, matched: i64, changed: i64, failed: i64) {
    let _ = db.execute(
        "INSERT INTO native_rule_metrics(rule_id,last_run,matched,changed,failed)
         SELECT id,unixepoch(),?2,?3,?4 FROM native_mail_rules WHERE id=?1
         ON CONFLICT(rule_id) DO UPDATE SET last_run=excluded.last_run,
         matched=matched+excluded.matched,changed=changed+excluded.changed,failed=failed+excluded.failed",
        (id, matched, changed, failed),
    );
}

pub fn telemetry(path: &Path) -> Result<serde_json::Value, String> {
    let db = db(path)?;
    if !exists(&db).map_err(|_| DB_ERROR)? {
        return Ok(serde_json::json!([]));
    }
    let active = ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(path)
        .cloned()
        .unwrap_or_default();
    // Older databases have jobs but no counters. Keep dashboard reads read-only.
    let metrics = if db
        .table_exists(None, "native_rule_metrics")
        .map_err(|_| DB_ERROR)?
    {
        "native_rule_metrics"
    } else {
        "(SELECT NULL rule_id,NULL last_run,0 matched,0 changed,0 failed)"
    };
    // Unfinished and failed jobs stay in the queue; only successes are folded
    // into the durable counters when the corresponding job is removed.
    let mut stmt = db
        .prepare(&format!(
            "SELECT r.id,json_extract(r.config,'$.name'),json_extract(r.config,'$.enabled'),
         count(j.id) FILTER (WHERE j.state='running')>0,
         nullif(max(coalesce(m.last_run,0),coalesce(max(j.started),0)),0),
         coalesce(m.matched,0)+count(j.id),coalesce(m.changed,0),
         coalesce(m.failed,0)+count(j.id) FILTER (WHERE j.state='failed'),
         count(j.id) FILTER (WHERE j.state IN ('pending','running'))
         FROM native_mail_rules r LEFT JOIN {metrics} m ON m.rule_id=r.id
         LEFT JOIN native_rule_jobs j ON j.rule_id=r.id GROUP BY r.id ORDER BY r.id"
        ))
        .map_err(|_| DB_ERROR)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(serde_json::json!({
                "name": row.get::<_, String>(1)?, "enabled": row.get::<_, bool>(2)?,
                "running": active.contains_key(&row.get::<_, i64>(0)?) || row.get::<_, bool>(3)?,
                "last_run": row.get::<_, Option<i64>>(4)?, "matched": row.get::<_, i64>(5)?,
                "changed": row.get::<_, i64>(6)?, "failed": row.get::<_, i64>(7)?,
                "pending": row.get::<_, i64>(8)?
            }))
        })
        .map_err(|_| DB_ERROR)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map(serde_json::Value::Array)
        .map_err(|_| DB_ERROR.into())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Rule {
    id: Option<i64>,
    revision: i64,
    name: String,
    account: String,
    field: String,
    contains: String,
    action: String,
    destination: Option<i64>,
    enabled: bool,
    #[serde(default)]
    pending: i64,
    #[serde(default)]
    failed: i64,
    #[serde(default)]
    last_error: Option<String>,
}
fn db(path: &Path) -> Result<Connection, String> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| DB_ERROR)?;
    db.busy_timeout(std::time::Duration::from_secs(4))
        .map_err(|_| DB_ERROR)?;
    db.pragma_update(None, "trusted_schema", false)
        .map_err(|_| DB_ERROR)?;
    if db
        .pragma_query_value::<i64, _>(None, "user_version", |r| r.get(0))
        .map_err(|_| DB_ERROR)?
        != inkwell_tauri::SCHEMA
    {
        return Err(DB_ERROR.into());
    }
    Ok(db)
}
fn exists(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='native_mail_rules')",[],|r|r.get(0))
}
fn read_rules(db: &Connection) -> rusqlite::Result<Vec<Rule>> {
    if !exists(db)? {
        return Ok(vec![]);
    }
    let mut stmt = db.prepare("SELECT r.id,r.revision,r.config,
      (SELECT count(*) FROM native_rule_jobs WHERE rule_id=r.id AND state IN ('pending','running')),
      (SELECT count(*) FROM native_rule_jobs WHERE rule_id=r.id AND state='failed'),
      (SELECT error FROM native_rule_jobs WHERE rule_id=r.id AND state='failed' ORDER BY id DESC LIMIT 1)
      FROM native_mail_rules r ORDER BY r.id")?;
    stmt.query_map([], |r| {
        let mut rule: Rule = serde_json::from_str(&r.get::<_, String>(2)?)
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        rule.id = r.get(0)?;
        rule.revision = r.get(1)?;
        rule.pending = r.get(3)?;
        rule.failed = r.get(4)?;
        rule.last_error = r.get(5)?;
        Ok(rule)
    })?
    .collect()
}
fn valid_target(db: &Connection, rule: &Rule) -> rusqlite::Result<bool> {
    db.query_row("SELECT count(*)=1 FROM accounts a WHERE a.provider='microsoft' AND a.email=?1 AND (?2 IS NULL OR EXISTS (SELECT 1 FROM remote_folders f WHERE f.id=?2 AND f.account_id=a.id AND coalesce(f.well_known,'') NOT IN ('inbox','drafts','outbox')))", params![rule.account,rule.destination], |r|r.get(0))
}
/// A manual not-junk decision overrides junk rules. Only filing rules choose a destination.
pub fn restore_destination(
    db: &Connection,
    account: &str,
    id: i64,
) -> rusqlite::Result<Option<OutlookMailAction>> {
    let rules = read_rules(db)?;
    if rules.is_empty() {
        return Ok(None);
    }
    db.query_row("SELECT id,remote_key,sender,subject,body,recipient FROM messages WHERE id=?", [id], |row| {
        for rule in &rules {
            if !rule.enabled || rule.account != account || !matches!(rule.action.as_str(), "move" | "archive") || !rule.matches(row)? { continue; }
            if !valid_target(db, rule)? { continue; }
            if let Some(dest) = rule.destination {
                let unsafe_folder:bool = db.query_row("SELECT well_known IN ('junkemail','deleteditems') FROM remote_folders WHERE id=?", [dest], |r|r.get(0))?;
                if unsafe_folder { continue; }
            }
            return Ok(rule.operation(id));
        }
        Ok(None)
    })
}
impl Rule {
    // Both rule queries project the four condition fields in the same order.
    fn matches(&self, row: &rusqlite::Row<'_>) -> rusqlite::Result<bool> {
        let col = match self.field.as_str() {
            "sender" => 2,
            "subject" => 3,
            "body" => 4,
            "recipient" => 5,
            _ => return Ok(false),
        };
        Ok(row
            .get_ref(col)?
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
            .contains(&self.contains.to_lowercase()))
    }

    fn operation(&self, id: i64) -> Option<OutlookMailAction> {
        let ids = vec![id];
        Some(match self.action.as_str() {
            "archive" => OutlookMailAction::Archive { ids },
            "junk" => OutlookMailAction::Junk { ids },
            "read" => OutlookMailAction::SetRead { ids, read: true },
            "flag" => OutlookMailAction::SetFlagged { ids, flagged: true },
            "favorite" => OutlookMailAction::SetStarred { ids, starred: true },
            "move" => OutlookMailAction::Move {
                ids,
                folder_id: self.destination?,
            },
            _ => return None,
        })
    }
}
pub fn manage(path: &Path, command: &str, input: Option<Rule>) -> Result<Vec<Rule>, String> {
    let mut db = db(path)?;
    if command == "list" {
        return read_rules(&db).map_err(|_| DB_ERROR.into());
    }
    let mut rule = input.ok_or("Choose a rule first.")?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| DB_ERROR)?;
    tx.execute_batch(SCHEMA).map_err(|_| DB_ERROR)?;
    if let Some(id) = rule.id {
        let current: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_mail_rules WHERE id=? AND revision=?)",
                (id, rule.revision),
                |r| r.get(0),
            )
            .map_err(|_| DB_ERROR)?;
        if !current {
            return Err("Rule changed. Reopen the rules manager.".into());
        }
        let running: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_rule_jobs WHERE rule_id=? AND state='running')",
                [id],
                |r| r.get(0),
            )
            .map_err(|_| DB_ERROR)?;
        if running {
            return Err("This rule is running. Try again after sync.".into());
        }
        tx.execute(
            "DELETE FROM native_rule_jobs WHERE rule_id=? AND state='pending'",
            [id],
        )
        .map_err(|_| DB_ERROR)?;
    }
    if command == "delete" && rule.id.is_some() {
        tx.execute("DELETE FROM native_rule_jobs WHERE rule_id=?", [rule.id])
            .map_err(|_| DB_ERROR)?;
        let _ = tx.execute("DELETE FROM native_rule_metrics WHERE rule_id=?", [rule.id]);
        tx.execute("DELETE FROM native_mail_rules WHERE id=?", [rule.id])
            .map_err(|_| DB_ERROR)?;
    } else if command == "save" {
        rule.name = rule.name.trim().to_string();
        rule.contains = rule.contains.trim().to_string();
        if rule.name.is_empty()
            || rule.name.len() > 320
            || rule.contains.is_empty()
            || rule.contains.len() > 1024
            || !matches!(
                rule.field.as_str(),
                "sender" | "subject" | "body" | "recipient"
            )
            || rule.operation(1).is_none()
            || (rule.action == "move") != rule.destination.is_some()
            || !valid_target(&tx, &rule).map_err(|_| DB_ERROR)?
        {
            return Err("Enter a name, condition, and valid action for this mailbox.".into());
        }
        rule.pending = 0;
        rule.failed = 0;
        rule.last_error = None;
        let json = serde_json::to_string(&rule).map_err(|_| DB_ERROR)?;
        if let Some(id) = rule.id {
            tx.execute("UPDATE native_mail_rules SET revision=revision+1,config=?,since=unixepoch() WHERE id=?",(json,id)).map_err(|_|DB_ERROR)?;
        } else {
            tx.execute(
                "INSERT INTO native_mail_rules(revision,config,since) VALUES(1,?,unixepoch())",
                [json],
            )
            .map_err(|_| DB_ERROR)?;
        }
    } else {
        return Err("Invalid rule operation.".into());
    }
    tx.commit().map_err(|_| DB_ERROR)?;
    read_rules(&db).map_err(|_| DB_ERROR.into())
}

// Queue the first match in the same transaction as the Inbox page and delta cursor.
pub fn enqueue(db: &Connection, account: &str, first: i64, last: i64) -> rusqlite::Result<()> {
    if first > last || !exists(db)? {
        return Ok(());
    }
    let rules: Vec<_> = read_rules(db)?
        .into_iter()
        .filter(|r| r.enabled && r.account == account)
        .collect();
    if rules.is_empty() {
        return Ok(());
    }
    let mut rows=db.prepare("SELECT id,remote_key,sender,subject,body,recipient,unixepoch(date) FROM messages WHERE id BETWEEN ? AND ? AND folder='inbox'")?;
    let mut cursor = rows.query([first, last])?;
    while let Some(row) = cursor.next()? {
        let Some(received) = row.get::<_, Option<i64>>(6)? else {
            continue;
        };
        for rule in &rules {
            if !rule.matches(row)? {
                continue;
            }
            let queued=db.execute("INSERT OR IGNORE INTO native_rule_jobs(rule_id,revision,message_id,remote_key) SELECT id,revision,?,? FROM native_mail_rules WHERE id=? AND since<=?",params![row.get::<_,i64>(0)?,row.get::<_,String>(1)?,rule.id,received])?;
            if queued > 0 {
                break;
            }
        }
    }
    Ok(())
}

#[derive(Default, Serialize)]
pub struct RunReport {
    matched: usize,
    changed: usize,
    failed: usize,
    errors: Vec<String>,
}

pub fn run(
    path: &Path,
    folder: &str,
    subfolders: bool,
    rule_id: Option<i64>,
    progress: impl FnMut(usize, usize),
) -> Result<RunReport, String> {
    run_with(path, folder, subfolders, rule_id, progress, |action| {
        send_outlook(path, action)
    })
}

fn run_with(
    path: &Path,
    folder: &str,
    subfolders: bool,
    rule_id: Option<i64>,
    mut progress: impl FnMut(usize, usize),
    mut send: impl FnMut(&OutlookMailAction) -> Result<(), String>,
) -> Result<RunReport, String> {
    let mut db = db(path)?;
    // Keep Workspace's separate paged reads stable, then release the writer lock before delivery.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| DB_ERROR)?;
    let rules: Vec<_> = read_rules(&tx)
        .map_err(|_| DB_ERROR)?
        .into_iter()
        .filter(|r| r.enabled && (rule_id.is_none() || r.id == rule_id))
        .collect();
    if rules.is_empty() {
        return Ok(RunReport::default());
    }
    let _checking = Checking::start(path, &rules);
    let mut totals = HashMap::<i64, (i64, i64, i64)>::new();
    for id in rules.iter().filter_map(|r| r.id) {
        totals.insert(id, (0, 0, 0));
    }
    let workspace = inkwell_tauri::Workspace::open(path).map_err(|_| DB_ERROR)?;
    let scope = if subfolders { "subfolders" } else { "folder" };
    let mut matches = Vec::new();
    let mut offset = 0;
    let mut lookup = tx
        .prepare("SELECT id,remote_key,sender,subject,body,recipient FROM messages WHERE id=?")
        .map_err(|_| DB_ERROR)?;
    loop {
        let page = workspace
            .scoped_messages(folder, "", offset, scope)
            .map_err(|_| DB_ERROR)?;
        offset = offset.checked_add(page.rows.len() as u32).ok_or(DB_ERROR)?;
        for message in page.rows {
            let Some(account) = message.outlook_account else {
                continue;
            };
            lookup
                .query_row([message.id], |row| {
                    for rule in &rules {
                        if rule.account == account && rule.matches(row)? {
                            if let Some(id) = rule.id {
                                totals.entry(id).or_default().0 += 1;
                            }
                            matches.push((rule, message.id, row.get::<_, String>(1)?));
                            break;
                        }
                    }
                    Ok(())
                })
                .map_err(|_| DB_ERROR)?;
        }
        if !page.more {
            break;
        }
    }
    drop(lookup);
    let _ = tx.execute_batch(METRICS);
    for (&id, &(matched, _, _)) in &totals {
        record(&tx, id, matched, 0, 0);
    }
    tx.commit().map_err(|_| DB_ERROR)?;

    let mut report = RunReport {
        matched: matches.len(),
        ..Default::default()
    };
    progress(0, report.matched);
    for (rule, id, key) in matches {
        let current = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages m JOIN accounts a ON a.id=m.account_id
            JOIN native_mail_rules r ON r.id=? AND r.revision=?
            WHERE m.id=? AND m.remote_key=? AND a.email=? AND a.provider='microsoft')",
            params![rule.id, rule.revision, id, key, rule.account],
            |row| row.get::<_, bool>(0),
        );
        let outcome = match current.and_then(|ok| {
            if ok {
                valid_target(&db, rule)
            } else {
                Ok(false)
            }
        }) {
            Ok(true) => rule
                .operation(id)
                .ok_or_else(|| "Invalid rule action.".to_string())
                .and_then(|op| send(&op)),
            Ok(false) => Err("The rule, mailbox, message, or destination changed.".into()),
            Err(_) => Err(DB_ERROR.into()),
        };
        if let Some(id) = rule.id {
            let (_, changed, failed) = totals.entry(id).or_default();
            if outcome.is_ok() {
                *changed += 1;
            } else {
                *failed += 1;
            }
        }
        match outcome {
            Ok(()) => report.changed += 1,
            Err(reason) => {
                report.failed += 1;
                if !report.errors.contains(&reason) {
                    report.errors.push(reason);
                }
            }
        }
        progress(report.changed + report.failed, report.matched);
    }
    if report.matched > 0
        && let Ok(tx) = db.transaction()
    {
        for (id, (_, changed, failed)) in totals {
            if changed + failed > 0 {
                record(&tx, id, 0, changed, failed);
            }
        }
        let _ = tx.commit();
    }
    Ok(report)
}

pub fn deliver(path: &Path) -> Result<usize, String> {
    deliver_with(path, |action| send_outlook(path, action))
}

fn send_outlook(path: &Path, action: &OutlookMailAction) -> Result<(), String> {
    let result = apply_outlook_mail(path, action)?;
    let item = result
        .items
        .into_iter()
        .next()
        .ok_or("No provider confirmation.")?;
    if item.status == OutlookMailStatus::Synchronized {
        Ok(())
    } else {
        Err(item
            .message
            .unwrap_or_else(|| "Outlook did not confirm the rule action.".into()))
    }
}
fn deliver_with(
    path: &Path,
    mut send: impl FnMut(&OutlookMailAction) -> Result<(), String>,
) -> Result<usize, String> {
    let mut db = db(path)?;
    if !exists(&db).map_err(|_| DB_ERROR)? {
        return Ok(0);
    }
    // Never replay an interrupted provider write: it may already have succeeded.
    db.execute("UPDATE native_rule_jobs SET state='failed', error='Interrupted action. Check Outlook before retrying.' WHERE state='running' AND started < unixepoch()-900", []).map_err(|_|DB_ERROR)?;
    let mut count = 0;
    let mut failed = 0;
    for _ in 0..10 {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| DB_ERROR)?;
        let job=tx.query_row("SELECT j.id,j.message_id,r.config,j.rule_id,EXISTS(SELECT 1 FROM messages m JOIN accounts a ON a.id=m.account_id WHERE m.id=j.message_id AND m.remote_key=j.remote_key AND m.folder='inbox' AND a.email=json_extract(r.config,'$.account')) FROM native_rule_jobs j JOIN native_mail_rules r ON j.rule_id=r.id AND j.revision=r.revision WHERE j.state='pending' ORDER BY j.id LIMIT 1",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,bool>(4)?))).optional().map_err(|_|DB_ERROR)?;
        let Some((job_id, message_id, json, rule_id, valid)) = job else {
            break;
        };
        let rule: Rule = serde_json::from_str(&json).map_err(|_| DB_ERROR)?;
        let ready = valid && rule.enabled && valid_target(&tx, &rule).map_err(|_| DB_ERROR)?;
        tx.execute(
            "UPDATE native_rule_jobs SET state='running',started=unixepoch() WHERE id=?",
            [job_id],
        )
        .map_err(|_| DB_ERROR)?;
        tx.commit().map_err(|_| DB_ERROR)?;
        let outcome = if ready {
            send(&rule.operation(message_id).ok_or(DB_ERROR)?)
        } else {
            Err("The mailbox, message, or destination changed.".into())
        };
        if let Err(reason) = outcome {
            failed += 1;
            db.execute(
                "UPDATE native_rule_jobs SET state='failed',error=? WHERE id=?",
                (reason, job_id),
            )
            .map_err(|_| DB_ERROR)?;
        } else {
            let tx = db.transaction().map_err(|_| DB_ERROR)?;
            if tx
                .execute("DELETE FROM native_rule_jobs WHERE id=?", [job_id])
                .map_err(|_| DB_ERROR)?
                > 0
            {
                let _ = tx.execute_batch(METRICS);
                record(&tx, rule_id, 1, 1, 0);
            }
            tx.commit().map_err(|_| DB_ERROR)?;
            count += 1;
        }
    }
    if failed > 0 {
        return Err(format!(
            "{failed} rule actions failed or unconfirmed. Check Email rules for details."
        ));
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_run_snapshots_pages_and_respects_scope_and_selection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inkwell.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA user_version=22;
            CREATE TABLE accounts(id INTEGER,provider TEXT,email TEXT);
            INSERT INTO accounts VALUES(1,'microsoft','work@example.test'),(2,'microsoft','other@example.test');
            CREATE TABLE remote_folders(id INTEGER,account_id INTEGER,well_known TEXT,remote_id TEXT,parent_remote_id TEXT);
            INSERT INTO remote_folders VALUES(1,1,'inbox','root',NULL),(2,1,'','child','root'),(3,1,'','leaf','child');
            CREATE TABLE local_folders(id INTEGER,parent TEXT);
            INSERT INTO local_folders VALUES(4,'remote:2'),(5,'local-4');
            CREATE TABLE messages(id INTEGER PRIMARY KEY,account_id INTEGER,remote_key TEXT,folder TEXT,remote_folder_id INTEGER,
                local_destination_id INTEGER,local_folder_override INTEGER DEFAULT 0,sender TEXT DEFAULT '',subject TEXT DEFAULT '',
                recipient TEXT DEFAULT '',body TEXT DEFAULT 'INVOICE',date TEXT DEFAULT '2001-01-01',unread INTEGER DEFAULT 1,starred INTEGER DEFAULT 0);
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<55)
            INSERT INTO messages(id,account_id,remote_key,folder,remote_folder_id) SELECT i,1,'1:graph:'||i,'inbox',1 FROM n;
            INSERT INTO messages(id,account_id,remote_key,folder,remote_folder_id) VALUES
                (56,1,'1:graph:a','remote',2),(57,1,'1:graph:b','remote',3),
                (58,1,'1:graph:c','local-4',NULL),(59,1,'1:graph:d','local-5',NULL),
                (60,2,'2:graph:e','inbox',NULL),(61,NULL,NULL,'inbox',NULL),(62,1,'1:graph:f','sent',NULL);").unwrap();
        for (action, enabled) in [("junk", false), ("flag", true), ("read", true)] {
            let rule = serde_json::from_value(serde_json::json!({"revision":0,"name":"Bills","account":"work@example.test","field":"body","contains":"invoice","action":action,"enabled":enabled})).unwrap();
            manage(&path, "save", Some(rule)).unwrap();
        }
        assert_eq!(
            run_with(&path, "inbox", true, Some(1), |_, _| {}, |_| panic!())
                .unwrap()
                .matched,
            0
        );
        assert!(telemetry(&path).unwrap()[0]["last_run"].is_null());
        let empty = run_with(&path, "trash", false, Some(3), |_, _| {}, |_| panic!()).unwrap();
        assert_eq!(empty.matched, 0);
        let checked = telemetry(&path).unwrap();
        assert!(checked[2]["last_run"].is_i64());
        assert_eq!(checked[2]["matched"], 0);
        assert!(checked[1]["last_run"].is_null());
        for (folder, nested, count) in [
            ("inbox", false, 55),
            ("remote:2", false, 1),
            ("remote:2", true, 4),
            ("local-4", false, 1),
            ("local-4", true, 2),
        ] {
            let report = run_with(
                &path,
                folder,
                nested,
                Some(3),
                |_, _| {},
                |op| {
                    assert!(matches!(op, OutlookMailAction::SetRead { read: true, .. }));
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(report.changed, count);
        }
        let report = run_with(
            &path,
            "inbox",
            true,
            None,
            |_, _| {},
            |op| {
                let OutlookMailAction::SetFlagged { ids, flagged: true } = op else {
                    panic!()
                };
                assert!((1..=59).contains(&ids[0]));
                if ids[0] == 1 {
                    let active = telemetry(&path).unwrap();
                    assert_eq!(active[1]["running"], true);
                    assert_eq!(active[1]["matched"], 59);
                    assert_eq!(active[0]["running"], false);
                    return Err("Denied".into());
                }
                assert_eq!(
                    db.execute(
                        "UPDATE messages SET folder='trash' WHERE id=? AND folder!='trash'",
                        [ids[0]]
                    )
                    .unwrap(),
                    1
                );
                Ok(())
            },
        )
        .unwrap();
        assert_eq!((report.matched, report.changed, report.failed), (59, 58, 1));
        assert_eq!(report.errors, ["Denied"]);
        let stats = telemetry(&path).unwrap();
        assert_eq!(
            stats[1],
            serde_json::json!({"name":"Bills","enabled":true,"running":false,
            "last_run":stats[1]["last_run"].as_i64().unwrap(),"matched":59,"changed":58,"failed":1,"pending":0})
        );
        assert_eq!(stats[2]["changed"], 63);
    }

    #[test]
    fn inbox_rules_persist_and_deliver_only_new_matches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inkwell.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA user_version=22;
            CREATE TABLE accounts(id INTEGER,provider TEXT,email TEXT);
            INSERT INTO accounts VALUES(1,'microsoft','work@example.test');
            CREATE TABLE remote_folders(id INTEGER,account_id INTEGER,well_known TEXT);
            INSERT INTO remote_folders VALUES(5,1,''),(9,2,'');
            CREATE TABLE messages(id INTEGER PRIMARY KEY,account_id INTEGER,remote_key TEXT,folder TEXT,sender TEXT,subject TEXT,body TEXT,recipient TEXT,date TEXT);
            INSERT INTO messages VALUES (1,1,'1:graph:old','inbox','x','invoice','','','2001-01-01'),
            (2,1,'1:graph:new','inbox','x','INVOICE due','','','2099-01-01'),
            (3,1,'1:graph:other','inbox','x','hello','','','2099-01-01');").unwrap();
        let mut rule:Rule=serde_json::from_value(serde_json::json!({"id":null,"revision":0,"name":"Bills","account":"work@example.test","field":"subject","contains":"Invoice","action":"move","destination":9,"enabled":true})).unwrap();
        assert!(manage(&path, "save", Some(rule.clone())).is_err());
        rule.destination = Some(5);
        let mut saved = manage(&path, "save", Some(rule.clone())).unwrap().remove(0);
        rule.action = "flag".into();
        rule.destination = None;
        manage(&path, "save", Some(rule)).unwrap();
        enqueue(&db, "work@example.test", 1, 3).unwrap();
        assert_eq!(manage(&path, "list", None).unwrap()[0].pending, 1);
        assert_eq!(telemetry(&path).unwrap()[0]["pending"], 1);
        assert_eq!(
            deliver_with(&path, |op| {
                assert!(matches!(op, OutlookMailAction::Move{ids,folder_id:5} if ids==&[2]));
                assert_eq!(telemetry(&path).unwrap()[0]["running"], true);
                Ok(())
            })
            .unwrap(),
            1
        );
        saved.enabled = false;
        let disabled = manage(&path, "save", Some(saved.clone()))
            .unwrap()
            .remove(0);
        assert!(manage(&path, "delete", Some(saved)).is_err());
        enqueue(&db, "work@example.test", 1, 3).unwrap();
        assert!(deliver_with(&path, |_| Err("Denied".into())).is_err());
        let stats = telemetry(&path).unwrap();
        assert_eq!(stats[0]["changed"], 1);
        assert_eq!(stats[0]["matched"], 1);
        assert_eq!(stats[0]["enabled"], false);
        assert_eq!(stats[1]["failed"], 1);
        assert_eq!(stats[1]["matched"], 1);
        assert_eq!(stats[1]["pending"], 0);
        assert!(stats[1]["last_run"].is_i64());
        assert!(!stats.to_string().contains("Denied"));
        let rules = manage(&path, "delete", Some(disabled)).unwrap();
        assert_eq!(telemetry(&path).unwrap().as_array().unwrap().len(), 1);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].failed, 1);
        assert_eq!(rules[0].last_error.as_deref(), Some("Denied"));
    }
}
