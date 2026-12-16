//! Local, advisory Inbox labels. Never modify messages or provider jobs.
use crate::assistant_model::{CATEGORIES, classify};
use inkwell_tauri::workspace_database;
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub engine: String,
    pub prompt: String,
    pub conditions: [String; 5],
}
impl Default for Config {
    fn default() -> Self {
        Self {
            engine: "qwen".into(),
            prompt: "Classify each email independently. Choose the best match. Do not treat marketing deadlines as urgent.".into(),
            conditions: ["Genuine time-sensitive action or a deadline.", "Genuine job, business or collaboration proposals.", "Marketing, promotions or sales.", "Phishing, scams or spam.", "Routine notices, receipts, personal mail or unclear."].map(String::from),
        }
    }
}
impl Config {
    fn validate(&self) -> Result<(), String> {
        if !matches!(self.engine.as_str(), "qwen" | "laya")
            || self.prompt.len() > 1000
            || self.conditions.iter().any(|s| s.len() > 400)
            || self
                .conditions
                .iter()
                .chain([&self.prompt])
                .any(|s| s.trim().is_empty() || s.contains("<|") || s.contains("|>"))
        {
            return Err("Enter a system prompt and five nonempty conditions without model control tokens. Limit the prompt to 1000 bytes and each condition to 400 bytes.".into());
        }
        Ok(())
    }
}
fn config(db: &Connection) -> Result<Config, String> {
    if !db
        .table_exists(None, "native_classification_config")
        .map_err(|_| STORAGE)?
    {
        return Ok(Config::default());
    }
    let json: String = db
        .query_row(
            "SELECT value FROM native_classification_config WHERE id=1",
            [],
            |r| r.get(0),
        )
        .map_err(|_| STORAGE)?;
    let settings: Config = serde_json::from_str(&json).map_err(|_| STORAGE)?;
    settings.validate()?;
    Ok(settings)
}

pub fn configure(command: &str, input: Option<Config>) -> Result<Config, String> {
    let path = workspace_database().ok_or(STORAGE)?;
    if command == "get" {
        return config(&open(&path, false).map_err(|_| STORAGE)?);
    }
    let settings = match command {
        "reset" => Config::default(),
        "save" => input.ok_or("Missing classification settings.")?,
        _ => return Err("Unknown classification setting.".into()),
    };
    settings.validate()?;
    let worker = WORKER.lock().map_err(|_| STORAGE)?;
    if worker.cancel.is_some() {
        return Err("Stop the current analysis before changing its settings.".into());
    }
    let mut db = open(&path, true).map_err(|_| STORAGE)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| STORAGE)?;
    if config(&tx)? != settings {
        tx.execute_batch("CREATE TABLE IF NOT EXISTS native_classification_config(id INTEGER PRIMARY KEY,value TEXT NOT NULL); DELETE FROM native_assistant_categories;").map_err(|_|STORAGE)?;
        tx.execute(
            "INSERT OR REPLACE INTO native_classification_config VALUES(1,?)",
            [serde_json::to_string(&settings).map_err(|_| STORAGE)?],
        )
        .map_err(|_| STORAGE)?;
    }
    tx.commit().map_err(|_| STORAGE)?;
    Ok(settings)
}

pub type Stream = tauri::ipc::Channel<serde_json::Value>;
fn publish(stream: &Option<Stream>, payload: serde_json::Value) {
    if let Some(channel) = stream {
        let _ = channel.send(payload);
    }
}
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

#[derive(Serialize)]
pub struct Snapshot {
    running: bool,
    error: Option<String>,
    total: usize,
    analyzed: usize,
    groups: Vec<Group>,
}
#[derive(Serialize)]
struct Group {
    name: String,
    rows: Vec<Row>,
}
#[derive(Serialize)]
struct Row {
    id: i64,
    identity: String,
    subject: String,
    date: String,
    sender: String,
    unread: bool,
    local: bool,
    outlook_account: Option<String>,
}

pub fn activity() -> &'static str {
    match WORKER.try_lock() {
        Ok(worker) if worker.cancel.is_some() => "Running",
        Ok(worker) if worker.error.is_some() => "Failed",
        Ok(_) => "Idle",
        Err(_) => "Busy",
    }
}
struct Worker {
    cancel: Option<Arc<AtomicBool>>,
    error: Option<String>,
}
static WORKER: Mutex<Worker> = Mutex::new(Worker {
    cancel: None,
    error: None,
});
const STORAGE: &str = "Could not access the Inbox classification cache.";

// Hash only classification inputs and identity. No triggers or cascading
// references: guarded mail writes must never execute a SQLite subprogram.
const IDENTITY: &str = "mail_identity(json_array(m.account_id,m.remote_key,m.date,m.sender,m.subject,substr(coalesce(m.body,''),1,1200)))";
const CACHE: &str = "CREATE TABLE IF NOT EXISTS native_assistant_categories(
    message_id INTEGER PRIMARY KEY, identity BLOB NOT NULL, label INTEGER NOT NULL CHECK(label BETWEEN 0 AND 4))";

fn check_schema(db: &Connection) -> rusqlite::Result<()> {
    if db.pragma_query_value::<i64, _>(None, "user_version", |r| r.get(0))? != inkwell_tauri::SCHEMA
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(())
}

fn open(path: &Path, write: bool) -> rusqlite::Result<Connection> {
    let mode = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.pragma_update(None, "trusted_schema", false)?;
    check_schema(&db)?;
    db.create_scalar_function(
        "mail_identity",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_DIRECTONLY,
        |ctx| Ok(Sha256::digest(ctx.get::<String>(0)?.as_bytes()).to_vec()),
    )?;
    if write {
        db.execute_batch(CACHE)?;
    }
    Ok(db)
}

fn snapshot(db: &Connection, running: bool, error: Option<String>) -> rusqlite::Result<Snapshot> {
    let mut result = Snapshot {
        running,
        error,
        total: 0,
        analyzed: 0,
        groups: CATEGORIES
            .map(|name| Group {
                name: name.into(),
                rows: Vec::new(),
            })
            .into(),
    };
    let exists: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='native_assistant_categories')",[],|r|r.get(0))?;
    if !exists {
        result.total = db.query_row(
            "SELECT count(*) FROM messages WHERE folder='inbox'",
            [],
            |r| r.get::<_, i64>(0),
        )? as usize;
        return Ok(result);
    }
    let mut query = db.prepare(&format!(
        "SELECT m.id,m.subject,m.date,m.sender,m.unread,CASE WHEN c.message_id IS NOT NULL THEN CASE WHEN c.identity={IDENTITY} THEN c.label END END,
         m.account_id IS NULL AND m.remote_key IS NULL AND m.remote_folder_id IS NULL AND m.local_destination_id IS NULL,
         CASE WHEN m.remote_key LIKE m.account_id||':graph:%' THEN (SELECT email FROM accounts WHERE id=m.account_id) END
        , lower(hex(c.identity)) FROM messages m LEFT JOIN native_assistant_categories c ON c.message_id=m.id
        WHERE m.folder='inbox' ORDER BY m.date DESC,m.id DESC"))?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        result.total += 1;
        if let Some(label) = row.get::<_, Option<u8>>(5)? {
            result
                .groups
                .get_mut(usize::from(label))
                .ok_or(rusqlite::Error::InvalidQuery)?
                .rows
                .push(Row {
                    id: row.get(0)?,
                    subject: row.get(1)?,
                    date: row.get(2)?,
                    sender: row.get(3)?,
                    unread: row.get(4)?,
                    local: row.get(6)?,
                    outlook_account: row.get(7)?,
                    identity: row.get(8)?,
                });
            result.analyzed += 1;
        }
    }
    Ok(result)
}

struct Mail {
    id: i64,
    date: String,
    unread: bool,
    local: bool,
    outlook_account: Option<String>,
    identity: Vec<u8>,
    sender: String,
    subject: String,
    excerpt: String,
}
fn pending(db: &Connection) -> rusqlite::Result<Vec<Mail>> {
    db.prepare(&format!(
        "SELECT m.id,{IDENTITY},m.sender,m.subject,substr(coalesce(m.body,''),1,1200),m.date,m.unread,
         m.account_id IS NULL AND m.remote_key IS NULL AND m.remote_folder_id IS NULL AND m.local_destination_id IS NULL,
         CASE WHEN m.remote_key LIKE m.account_id||':graph:%' THEN (SELECT email FROM accounts WHERE id=m.account_id) END
        FROM messages m WHERE m.folder='inbox' AND NOT EXISTS
        (SELECT 1 FROM native_assistant_categories c WHERE c.message_id=m.id AND c.identity={IDENTITY})
        ORDER BY m.date DESC,m.id DESC LIMIT ?"))?
    .query_map([128_i64], |r| Ok(Mail {
            id: r.get(0)?, identity: r.get(1)?, sender: r.get(2)?, subject: r.get(3)?, excerpt: r.get(4)?,
            date:r.get(5)?, unread:r.get(6)?, local:r.get(7)?,outlook_account:r.get(8)?,
    }))?.collect()
}

fn save(db: &mut Connection, batch: &[Mail], labels: &[usize]) -> rusqlite::Result<Vec<i64>> {
    let mut saved = vec![];
    // No DB lock during inference. Recheck identity and placement atomically.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    check_schema(&tx)?;
    let sql = format!(
        "INSERT OR REPLACE INTO native_assistant_categories(message_id,identity,label)
        SELECT m.id,?2,?3 FROM messages m WHERE m.id=?1 AND m.folder='inbox' AND {IDENTITY}=?2"
    );
    for (mail, label) in batch.iter().zip(labels) {
        if tx.execute(&sql, params![mail.id, mail.identity, *label as i64])? == 1 {
            saved.push(mail.id);
        }
    }
    tx.commit()?;
    Ok(saved)
}

fn run(mut db: Connection, cancel: &AtomicBool, stream: &Option<Stream>) -> Result<(), String> {
    let settings = config(&db)?;
    let stage = |label: &str| publish(stream, serde_json::json!({"stage":label}));
    if settings.engine == "laya" {
        crate::laya::setup(cancel, |message| stage(&message))?;
    } else {
        crate::assistant_model::setup(cancel, |message| stage(&message))?;
    }
    while !cancel.load(Ordering::Acquire) {
        let batch = pending(&db).map_err(|_| STORAGE)?;
        if batch.is_empty() {
            break;
        }
        for mail in batch {
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            stage(if settings.engine == "laya" {
                "Classifying with Laya"
            } else {
                "Classifying with Qwen"
            });
            let inputs = [(
                mail.sender.as_str(),
                mail.subject.as_str(),
                mail.excerpt.as_str(),
            )];
            let labels = if settings.engine == "laya" {
                crate::laya::classify(&inputs, &settings.prompt, &settings.conditions, cancel)?
            } else {
                classify(&inputs, &settings.prompt, &settings.conditions, cancel)?
            };
            if labels.len() != 1 || labels[0] >= CATEGORIES.len() {
                return Err("Invalid classification response.".into());
            }
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            if !save(&mut db, std::slice::from_ref(&mail), &labels)
                .map_err(|_| STORAGE)?
                .is_empty()
            {
                let row = Row {
                    id: mail.id,
                    identity: mail
                        .identity
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect(),
                    subject: mail.subject,
                    sender: mail.sender,
                    date: mail.date,
                    unread: mail.unread,
                    local: mail.local,
                    outlook_account: mail.outlook_account,
                };
                publish(
                    stream,
                    serde_json::json!({"row":row,"group":CATEGORIES[labels[0]]}),
                );
            }
        }
    }
    Ok(())
}

pub fn control(command: &str, stream: Option<Stream>) -> Result<Snapshot, String> {
    if !matches!(command, "start" | "stop" | "status") {
        return Err("Unknown classification command.".into());
    }
    let mut worker = WORKER.lock().map_err(|_| "Classifier unavailable.")?;
    if command == "stop"
        && let Some(cancel) = worker.cancel.take()
    {
        cancel.store(true, Ordering::Release);
    }
    let path = workspace_database().ok_or("No workspace available.")?;
    let db = open(&path, command == "start").map_err(|_| STORAGE)?;
    let mut result =
        snapshot(&db, worker.cancel.is_some(), worker.error.clone()).map_err(|_| STORAGE)?;
    if command == "start" && !result.running {
        worker.error = None;
        result.error = None;
        if result.analyzed < result.total {
            let cancel = Arc::new(AtomicBool::new(false));
            let token = cancel.clone();
            thread::Builder::new()
                .name("inbox-classifier".into())
                .spawn(move || {
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        run(db, &token, &stream)
                    }))
                    .unwrap_or_else(|_| Err("Inbox classifier interrupted.".into()));
                    if let Ok(mut worker) = WORKER.lock()
                        && !token.load(Ordering::Acquire)
                    {
                        worker.cancel = None;
                        worker.error = outcome.err();
                        publish(
                            &stream,
                            serde_json::json!({"finished":true,"error":worker.error}),
                        );
                    }
                })
                .map_err(|_| "Could not start the Inbox classifier.")?;
            worker.cancel = Some(cancel);
            result.running = true;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_workspace_is_untouched() -> rusqlite::Result<()> {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("unsupported.db");
        let db = Connection::open(&path)?;
        db.pragma_update(None, "user_version", 21)?;
        assert!(open(&path, true).is_err());
        assert!(!db.table_exists(None, "native_assistant_categories")?);
        Ok(())
    }

    #[test]
    fn synthetic_inbox_cache_tracks_identity_and_placement() -> rusqlite::Result<()> {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("synthetic.db");
        Connection::open(&path)?.execute_batch("PRAGMA user_version=22;
        CREATE TABLE accounts(id INTEGER PRIMARY KEY,email TEXT);
        INSERT INTO accounts VALUES(1,'test@example.test');
        CREATE TABLE messages(id INTEGER PRIMARY KEY,account_id INTEGER,remote_key TEXT,date TEXT,sender TEXT,subject TEXT,body TEXT,unread INTEGER,folder TEXT);
        INSERT INTO messages VALUES(1,1,'one','2026-01-01','A','First','abc',1,'inbox'),
        (2,1,'two','2026-01-02','B','Second','abc',1,'inbox'),
        (3,1,'three','2026-01-02','C','Third','abc',1,'inbox'),
        (4,1,'four','2026-01-03','D','Fourth','abc',1,'sent');
        ALTER TABLE messages ADD COLUMN remote_folder_id INTEGER;
        ALTER TABLE messages ADD COLUMN local_destination_id INTEGER;
        UPDATE messages SET account_id=NULL,remote_key=NULL WHERE id=1;
        UPDATE messages SET remote_key='1:graph:three' WHERE id=3;")?;
        let reader = open(&path, false)?;
        assert_eq!(snapshot(&reader, false, None)?.total, 3);
        assert!(!reader.table_exists(None, "native_assistant_categories")?);
        let mut db = open(&path, true)?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='trigger'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        db.pragma_update(None, "foreign_keys", true)?;
        for statement in [
            "EXPLAIN DELETE FROM messages WHERE id=1",
            "EXPLAIN UPDATE messages SET body='draft' WHERE id=1",
            "EXPLAIN INSERT INTO messages(folder) VALUES('drafts')",
        ] {
            let ops = db
                .prepare(statement)?
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert!(!ops.iter().any(|op| op == "Program"));
        }
        let batch = pending(&db)?;
        assert_eq!(batch.iter().map(|m| m.id).collect::<Vec<_>>(), [3, 2, 1]);
        db.execute("UPDATE messages SET remote_key='changed' WHERE id=2", [])?;
        db.pragma_update(None, "user_version", 23)?;
        assert!(save(&mut db, &batch, &[1, 1, 1]).is_err());
        db.pragma_update(None, "user_version", 22)?;
        assert_eq!(snapshot(&db, false, None)?.analyzed, 0);
        save(&mut db, &batch, &[1, 1, 1])?;
        drop(db);
        let db = open(&path, true)?;
        db.execute("UPDATE messages SET unread=0", [])?;
        let status = snapshot(&db, false, None)?;
        assert_eq!((status.total, status.analyzed), (3, 2));
        assert!(status.groups[1].rows[1].local);
        assert_eq!(
            status.groups[1].rows[0].outlook_account.as_deref(),
            Some("test@example.test")
        );
        assert_eq!(
            status.groups[1]
                .rows
                .iter()
                .map(|m| (m.id, m.unread))
                .collect::<Vec<_>>(),
            [(3, false), (1, false)]
        );
        db.execute("UPDATE messages SET folder='archive' WHERE id=1", [])?;
        db.execute("UPDATE messages SET body='new' WHERE id=3", [])?;
        assert_eq!(snapshot(&db, false, None)?.analyzed, 0);
        db.execute("INSERT OR REPLACE INTO messages SELECT id,2,remote_key,date,sender,subject,body,unread,'inbox',NULL,NULL FROM messages WHERE id=1", [])?;
        assert_eq!(pending(&db)?.len(), 3);
        Ok(())
    }
}
