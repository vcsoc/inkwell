use crate::outlook_mail_write::{OutlookMailAction, OutlookMailStatus, apply_outlook_mail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

const DB_ERROR: &str = "Could not access email rules. Refresh and try again.";
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS native_mail_rules(
 id INTEGER PRIMARY KEY AUTOINCREMENT, revision INTEGER NOT NULL, config TEXT NOT NULL, since INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS native_rule_jobs(
 id INTEGER PRIMARY KEY AUTOINCREMENT, rule_id INTEGER NOT NULL, revision INTEGER NOT NULL,
 message_id INTEGER NOT NULL, remote_key TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'pending', started INTEGER, error TEXT,
 UNIQUE(rule_id,remote_key));";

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
impl Rule {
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
            let col = match rule.field.as_str() {
                "sender" => 2,
                "subject" => 3,
                "body" => 4,
                "recipient" => 5,
                _ => continue,
            };
            if !row
                .get_ref(col)?
                .as_str()
                .unwrap_or_default()
                .to_lowercase()
                .contains(&rule.contains.to_lowercase())
            {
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

pub fn deliver(path: &Path) -> Result<usize, String> {
    deliver_with(path, |action| {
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
    })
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
        let job=tx.query_row("SELECT j.id,j.message_id,r.config,EXISTS(SELECT 1 FROM messages m JOIN accounts a ON a.id=m.account_id WHERE m.id=j.message_id AND m.remote_key=j.remote_key AND m.folder='inbox' AND a.email=json_extract(r.config,'$.account')) FROM native_rule_jobs j JOIN native_mail_rules r ON j.rule_id=r.id AND j.revision=r.revision WHERE j.state='pending' ORDER BY j.id LIMIT 1",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,bool>(3)?))).optional().map_err(|_|DB_ERROR)?;
        let Some((job_id, message_id, json, valid)) = job else {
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
            db.execute("DELETE FROM native_rule_jobs WHERE id=?", [job_id])
                .map_err(|_| DB_ERROR)?;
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
        assert_eq!(
            deliver_with(&path, |op| {
                assert!(matches!(op, OutlookMailAction::Move{ids,folder_id:5} if ids==&[2]));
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
        let rules = manage(&path, "delete", Some(disabled)).unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].failed, 1);
        assert_eq!(rules[0].last_error.as_deref(), Some("Denied"));
    }
}
